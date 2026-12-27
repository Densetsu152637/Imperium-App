//! A `model.chat`: the conversation's request, its stream collected into a reply.

use ::ratio::host::CompactorMeter;

use super::call::AskAgain;
use super::conv::Snapshot;
use super::requests::options_of;
use super::thinking::caps_itself;
use super::*;

/// A conversation's message as the chat request sends it: an assistant message with its calls,
/// a tool result paired with its call by id, a user message with its images.
pub(super) fn chat_message(m: &ConvMessage) -> ChatMessage {
    match m.role {
        "assistant" => ChatMessage::Assistant {
            content: (!m.text.is_empty() || m.calls.is_empty()).then(|| m.text.clone()),
            tool_calls: m
                .calls
                .iter()
                .map(|c| imperium_api::ToolCall {
                    id: c.id.clone(),
                    kind: "function".to_owned(),
                    function: imperium_api::FunctionCall {
                        name: c.name.clone(),
                        arguments: c.arguments.clone(),
                    },
                })
                .collect(),
        },
        "tool" => ChatMessage::Tool {
            tool_call_id: m.answers.clone().unwrap_or_default(),
            content: m.text.clone(),
        },
        "system" => ChatMessage::System {
            content: m.text.clone(),
        },
        _ => ChatMessage::User {
            content: m.text.clone(),
            images: m.images.clone(),
        },
    }
}

/// What a collected reply holds.
pub(super) struct Collected {
    pub(super) text: String,
    pub(super) end: ::ratio::host::StreamEnd,
    pub(super) tokens: Option<Vec<TokenLogprob>>,
    pub(super) enforced: Option<Enforced>,
    pub(super) tool_calls: Vec<imperium_api::ToolCall>,
    /// The size of the prompt as the provider reported it for the last attempt.
    pub(super) prompt: Option<u64>,
    /// The loop a watched call's watch reported.
    pub(super) loop_signal: Option<::ratio::host::LoopSignal>,
}

/// The checks Ratio makes of a reply's tool calls (`HOST_API_VERSION` 5), made before the reply
/// joins its conversation: at most [`MAX_TOOL_CALLS`](::ratio::host::MAX_TOOL_CALLS), ids
/// non-empty and distinct, arguments JSON text.
pub(super) fn check_tool_calls(calls: &[imperium_api::ToolCall]) -> Result<(), HostError> {
    let failed = |message: String| HostError::ModelFailed {
        message: Labelled::plain(message),
    };
    if calls.len() > ::ratio::host::MAX_TOOL_CALLS {
        return Err(failed(format!(
            "the model made {} tool calls in one reply, more than {}",
            calls.len(),
            ::ratio::host::MAX_TOOL_CALLS
        )));
    }
    let mut seen = std::collections::BTreeSet::new();
    for c in calls {
        if c.id.is_empty() || !seen.insert(c.id.as_str()) {
            return Err(failed(format!(
                "the model's call to `{}` has an empty or repeated id",
                c.function.name
            )));
        }
        if serde_json::from_str::<serde_json::Value>(&c.function.arguments).is_err() {
            return Err(failed(format!(
                "the model's call `{}` to `{}` has arguments that are not JSON",
                c.id, c.function.name
            )));
        }
    }
    Ok(())
}

impl Collected {
    /// Reads calls a local model wrote as text, as the native loop does, before the
    /// conversation, Ratio's checks or the program see the reply: from here on they are calls
    /// like any other.
    fn read_text_calls(&mut self, local: bool, offered: &[String]) {
        use crate::agent::call_repair;
        if !call_repair::read_text_calls(local, &mut self.text, &mut self.tool_calls, offered) {
            return;
        }
        self.tool_calls = std::mem::take(&mut self.tool_calls)
            .into_iter()
            .map(call_repair::vet_as_json)
            .collect();
        if self.end.finish == ::ratio::host::Finish::Done {
            self.end.finish = ::ratio::host::Finish::ToolCalls;
        }
    }

    pub(super) fn into_response(self, labels: Labels, schema_asked: bool) -> ModelResponse {
        ModelResponse {
            // A secret request reaches a local model only, and its reply is secret.
            text: Labelled::new(self.text, labels),
            usage: self.end.usage,
            tokens: self.tokens.map(|t| {
                t.into_iter()
                    .map(|t| ::ratio::host::TokenLogprob {
                        token: t.token,
                        logprob: t.logprob,
                        top: t.top,
                    })
                    .collect()
            }),
            finish: self.end.finish,
            loop_signal: self.loop_signal,
            // Each call is labelled as the reply is: the model wrote it.
            tool_calls: self
                .tool_calls
                .iter()
                .map(|c| {
                    ::ratio::host::ToolCall::new(
                        &c.id,
                        &c.function.name,
                        Labelled::new(c.function.arguments.clone(), labels),
                    )
                })
                .collect(),
            // Claimed only for a request with a schema, and only as the client reported it.
            constrained: self.enforced.filter(|_| schema_asked).map(|e| match e {
                Enforced::Native => ::ratio::host::Mechanism::Native,
                Enforced::Grammar => ::ratio::host::Mechanism::Grammar,
            }),
        }
    }
}

/// Reads a stream to its end, handing each delta to `sink` and recording the call if a
/// compactor meter was supplied.
pub(super) async fn collect(
    stream: &mut models::HostStream,
    sink: Option<&Arc<dyn TextSink>>,
    meter: Option<&CompactorMeter>,
) -> Result<Collected, HostError> {
    let mut text = String::new();
    loop {
        match std::future::poll_fn(|cx| stream.poll_next(cx)).await {
            StreamItem::Delta(d) => {
                if let Some(sink) = sink
                    && d.labels.is_empty()
                {
                    sink.delta(&d.value);
                }
                text.push_str(&d.value);
            }
            StreamItem::End(end) => {
                if let Some(meter) = meter {
                    meter.record(end.usage);
                }
                let extras = stream.extras.lock().unwrap_or_else(PoisonError::into_inner);
                return Ok(Collected {
                    text,
                    end,
                    tokens: extras.tokens.clone(),
                    enforced: extras.enforced,
                    prompt: extras.prompt,
                    loop_signal: extras.loop_signal,
                    // Repaired as the native loop repairs them, before the conversation, the
                    // program or a dispatch reads them.
                    tool_calls: extras
                        .tool_calls
                        .iter()
                        .cloned()
                        .map(crate::agent::call_repair::vet_as_json)
                        .collect(),
                });
            }
            StreamItem::Failed(error, usage) => {
                if let Some(meter) = meter {
                    meter.record(usage.unwrap_or_default());
                }
                return Err(error);
            }
        }
    }
}

/// A chat call that passed its checks and is ready to run.
pub(super) struct ChatCall {
    pub(super) host: Arc<RatioHost>,
    pub(super) frame: FrameCtx,
    pub(super) cx: EffectCtx,
    pub(super) entry: ModelEntry,
    /// The conversation as the call found it.
    pub(super) snapshot: Snapshot,
    pub(super) tools: Vec<imperium_api::ToolSpec>,
    pub(super) max_tokens: Option<u64>,
    pub(super) seam: RequestSeam,
    pub(super) owner: String,
    pub(super) conv: i64,
    pub(super) labels: Labels,
    pub(super) main: bool,
    /// Whether `max_tokens` is the program's own, not the model's limit Ratio filled in.
    pub(super) own_cap: bool,
    /// How the call may think.
    pub(super) thinking: super::thinking::Thinking,
}

impl ChatCall {
    /// Sends the conversation, fitted to the model's window, and reads the reply to its end; the
    /// caller appends it once it is delivered.
    pub(super) async fn run(self) -> Result<Collected, HostError> {
        let mut draft = fit::fitted(&self, None).await?;
        let mut refused: Option<::ratio::host::Usage> = None;
        // Whether a call the model wrote as text is read depends on the tools it was offered.
        let offered: Vec<String> = self.tools.iter().map(|tool| tool.name.clone()).collect();
        let (mut got, estimated) = loop {
            let (messages, spans) = draft.into_request();
            let estimated = fit::request_tokens(&messages, &self.tools);
            let context = self
                .host
                .context_accounting
                .as_ref()
                .map(|accounting| accounting.request(&messages, &self.tools, spans));
            let route = crate::runtime::Route {
                main: self.main,
                conv: (!self.main).then_some(self.conv),
            };
            let request = StreamRequest {
                max_tokens: self.max_tokens,
                own_cap: self.own_cap,
                thinking: self.thinking,
                seam: self.seam.clone(),
                route,
                context,
                ask_again: Some(AskAgain {
                    turn: Arc::clone(&self.host.requests),
                    max_steps: self.host.info.max_steps,
                    gate: self.host.gate.clone(),
                    ledgers: self.frame.ledgers.clone(),
                    node: self.frame.node,
                }),
                ..self.request(messages, self.tools.clone())
            };
            // The turn may have ended while a summary was written (the user's plain No, a stop).
            self.still_wanted()?;
            self.host.requests.count();
            let mut stream =
                self.host
                    .start_stream(&self.frame, self.cx.clone(), request, self.main);
            let sink = self.main.then(|| self.host.text.clone()).flatten();
            let error = match collect(&mut stream, sink.as_ref(), None).await {
                Ok(got) => break (got, estimated),
                Err(error) => error,
            };
            let overflow = stream
                .extras
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .overflow
                .take();
            // One smaller resend for a refusal, never the same request again.
            let Some(overflow) = overflow.filter(|_| refused.is_none()) else {
                return Err(error);
            };
            self.learn(&overflow, estimated);
            self.admit()?;
            draft = fit::fitted(&self, Some(estimated)).await?;
            if draft.tokens(&self.tools) >= estimated {
                return Err(error);
            }
            refused = Some(overflow.usage);
            self.notice(
                "the server refused the request as larger than its context; it is sent again, \
                 smaller"
                    .to_owned(),
            );
        };
        if let Some(refused) = refused {
            got.end.usage.input_tokens += refused.input_tokens;
            got.end.usage.output_tokens += refused.output_tokens;
            got.end.usage.cost += refused.cost;
        }
        if got.end.finish == ::ratio::host::Finish::Cancelled {
            // A cancelled call adds nothing to the conversation.
            return Err(self.cancelled());
        }
        // The reply's usage adds up every attempt, so the prompt's own size is read.
        if let Some(reported) = got.prompt {
            self.host
                .fits
                .observe(&self.entry.spec, estimated, reported);
        }
        got.read_text_calls(self.entry.model.local, &offered);
        if self.main {
            let answer = got.tool_calls.is_empty() && !got.text.trim().is_empty();
            self.host.answered.store(answer, Ordering::SeqCst);
        }
        Ok(got)
    }

    /// Takes in what a refusal said about the model's window and the request's size.
    fn learn(&self, overflow: &models::Overflow, estimated: u64) {
        let fits = &self.host.fits;
        // A small figure from a remote endpoint is not believed.
        let local = self.entry.model.local;
        if let Some(limit) = overflow.limit.filter(|limit| local || *limit >= 4_096) {
            fits.learn_limit(&self.entry.spec, limit);
            // The runtime keeps it too, so the next agent on this model starts with it.
            let model = &self.entry.model;
            if let Some(local) = self.entry.calls.runtime.local_for(model) {
                local.note_context_limit(&model.model, limit);
            }
        }
        if let Some(prompt) = overflow.prompt {
            fits.observe(&self.entry.spec, estimated, prompt);
        }
    }

    /// A request of `messages` to the call's model with nothing set beyond what every one has.
    fn request(
        &self,
        messages: Vec<ChatMessage>,
        tools: Vec<imperium_api::ToolSpec>,
    ) -> StreamRequest {
        StreamRequest {
            entry: self.entry.clone(),
            max_tokens: None,
            own_cap: false,
            thinking: super::thinking::Thinking::default(),
            input_estimate: input_estimate(&messages, &tools),
            labels: self.labels,
            usage: self.host.usage.clone(),
            seam: RequestSeam::default(),
            raw: None,
            extras: Arc::default(),
            observe: None,
            prompt_tokens: self
                .entry
                .model
                .local
                .then(|| prompt_tokens(&messages, &tools)),
            route: crate::runtime::Route::default(),
            context: None,
            ask_again: None,
            loop_watch: None,
            messages,
            tools,
        }
    }

    /// Starts the model's summary of older messages, asked for by `messages`. A local model writes
    /// it without thinking first and under a cap, as a compaction between turns has it.
    pub(super) fn start_summary(&self, messages: Vec<ChatMessage>) -> models::HostStream {
        let mut request = self.request(messages, Vec::new());
        let model = &self.entry.model;
        if model.local {
            request.max_tokens = Some(u64::from(crate::agent::MAX_LOCAL_SUMMARY_REPLY));
            request.own_cap = true;
            request.thinking.off = true;
            let reasons = self.entry.calls.runtime.reasons(model);
            request.thinking.effort = reasons.then_some(imperium_api::Effort::Low);
        }
        self.host
            .start_stream(&self.frame, self.cx.clone(), request, self.main)
    }

    /// An error once the call was cancelled: nothing more is sent for it.
    fn still_wanted(&self) -> Result<(), HostError> {
        if self.cx.cancel.is_cancelled() || self.entry.calls.over() {
            return Err(self.cancelled());
        }
        Ok(())
    }

    /// Asks the session's budgets whether the call's model may be called now, for a call that is
    /// still wanted.
    pub(super) fn admit(&self) -> Result<(), HostError> {
        self.still_wanted()?;
        self.host.admit(&self.frame, &self.entry)
    }

    /// How a cancelled call to the model ends.
    pub(super) fn cancelled(&self) -> HostError {
        HostError::Cancelled(if self.entry.location == Location::Local {
            ::ratio::host::CancelOutcome::Aborted
        } else {
            ::ratio::host::CancelOutcome::Abandoned
        })
    }

    /// Tells the session something about the call as it runs.
    pub(super) fn notice(&self, message: String) {
        (self.entry.calls.emit)(imperium_protocol::session::SessionEvent::Notice { message });
    }

    /// Tells the watch the text a request carries in place of messages labelled secret.
    pub(super) fn tell_secret(&self, text: &str, labels: Labels) {
        if let Some(watch) = self.host.watch.as_ref().filter(|_| !labels.is_empty()) {
            watch.labelled(text);
        }
    }
}

/// The labels a `model.chat` carries (its conversation's and its options'), refused when they
/// would reach a hosted model.
fn chat_labels(
    view: &ConvView,
    req: &RatioChatRequest,
    entry: &ModelEntry,
    name: &str,
) -> Result<Labels, HostError> {
    let labels = view.labels
        | req
            .options
            .iter()
            .fold(Labels::NONE, |acc, (_, v)| acc | v.scan());
    if (req.secret || !labels.is_empty()) && entry.location != Location::Local {
        return Err(HostError::secrecy(format!(
            "Imperium refuses a labelled conversation to the hosted model `{name}`"
        )));
    }
    Ok(labels)
}

/// What the token estimates count of `messages`: them without their images, whose `data:` URLs are
/// base64 that no model reads as text, and the tokens those images are counted as instead.
pub(super) fn countable(messages: &[ChatMessage]) -> (Vec<ChatMessage>, u64) {
    let mut images_seen = 0;
    let texts = messages
        .iter()
        .map(|message| match message {
            ChatMessage::User { content, images } => {
                images_seen += images.len() as u64;
                ChatMessage::user(content.clone())
            }
            other => other.clone(),
        })
        .collect();
    (texts, images_seen * crate::breakdown::IMAGE_TOKENS)
}

/// Imperium's estimate of a request's input, for the usage of a reply that reports none.
fn input_estimate(messages: &[ChatMessage], tools: &[imperium_api::ToolSpec]) -> u64 {
    let (texts, image_tokens) = countable(messages);
    let messages: u64 = texts
        .iter()
        .map(|m| estimate_tokens(&m.to_wire().to_string()))
        .sum();
    let tools: u64 = tools
        .iter()
        .map(|t| estimate_tokens(&t.to_wire().to_string()))
        .sum();
    messages + image_tokens + tools
}

/// The tokens a local model's slot reserves for a request.
fn prompt_tokens(messages: &[ChatMessage], tools: &[imperium_api::ToolSpec]) -> u32 {
    let tools: Vec<String> = tools.iter().map(|t| t.to_wire().to_string()).collect();
    let (texts, image_tokens) = countable(messages);
    let text_tokens = crate::runtime::prompt_tokens(&texts, tools.iter().map(String::as_str));
    crate::runtime::whole(text_tokens + image_tokens as f64)
}

impl RatioHost {
    /// `context.current()`: the frame's conversation by its `context` setting (a block's is
    /// its nearest non-block ancestor's).
    pub(super) fn current_conversation(&self, frame: &FrameCtx) -> Result<ConvId, HostError> {
        // A frame that never opened through `open_frame` (the session's own) by Imperium's
        // record of it, never by the context passed in.
        let context = self
            .frames
            .scope_of(&frame.path)
            .map_or(::ratio::frame::Context::None, |s| s.context);
        self.convs.current(&frame.path, context)
    }

    /// The checks of a `model.chat`, and what its request is made from.
    pub(super) fn begin_chat(
        self: &Arc<Self>,
        frame: &FrameCtx,
        cx: EffectCtx,
        conv: ConvId,
        req: &RatioChatRequest,
    ) -> Result<ChatCall, HostError> {
        if req.instructions.is_some() {
            // Imperium never renders a prompt itself; Ratio's render function is not in the
            // pin yet. Nothing is sent and the conversation is unchanged.
            return Err(HostError::unsupported(format!(
                "`{}` with instructions needs Ratio's prompt render function, which is not in \
                 this release's pin; no model was called and the conversation is unchanged",
                req.builtin
            )));
        }
        let id = conv.0 as i64;
        let main = id == MAIN_CONVERSATION;
        if main && !*lock(&self.turn_appended) {
            return Err(HostError::Invalid {
                message: "the main conversation has no message of this turn yet: call \
                          `context.append_turn` first"
                    .to_owned(),
            });
        }
        let owner = if main {
            String::new()
        } else {
            self.convs.owner(&frame.path)
        };
        let name = self.chat_model_name(frame, req)?;
        let entry = self.model(&name)?.clone();
        entry.refuse_unavailable()?;
        self.admit_contained(&frame.path, &name)?;
        let snapshot = self.convs.snapshot(&owner, id)?;
        self.refuse_pending(id)?;
        let tools = self.offered_tools(frame, req)?;
        let labels = chat_labels(&snapshot.view, req, &entry, &name)?;
        let opts = options_of(&req.options);
        let (seam, sampling_dropped) = self.seam_for(frame, &entry, opts.as_ref(), None)?;
        self.admit(frame, &entry)?;
        let thinking = self.thinking_for(
            frame,
            &entry,
            opts.as_ref(),
            req.thinking_cap,
            &seam,
            req.max_tokens,
        );
        let own_cap = caps_itself(opts.as_ref(), entry.card.max_output);
        for what in sampling_dropped {
            self.notice_unapplied(what, &entry);
        }
        // The safe point only once every check passed: a refused call takes nothing in. What
        // it takes in is unlabelled, so the labels checked above still hold.
        let snapshot = if main {
            self.take_safe_point();
            self.convs.snapshot(&owner, id)?
        } else {
            snapshot
        };
        self.tell_labelled(&snapshot.view);
        Ok(ChatCall {
            host: Arc::clone(self),
            frame: frame.clone(),
            cx,
            entry,
            snapshot,
            tools,
            max_tokens: req.max_tokens,
            seam,
            owner,
            conv: id,
            labels,
            main,
            own_cap,
            thinking,
        })
    }

    /// The name of the model a `model.chat` calls: the request's, else the frame's.
    fn chat_model_name(
        &self,
        frame: &FrameCtx,
        req: &RatioChatRequest,
    ) -> Result<String, HostError> {
        req.model
            .as_ref()
            .map(|m| m.0.to_string())
            .or_else(|| self.frame_model(frame).map(|m| m.name.clone()))
            .ok_or_else(|| HostError::NotFound {
                message: "no model in this session".to_owned(),
            })
    }

    /// Refuses a model call on a conversation that holds tool calls nobody answered yet.
    fn refuse_pending(&self, id: i64) -> Result<(), HostError> {
        let pending = self.convs.pending_calls(id)?;
        if let Some(call) = pending.first() {
            return Err(HostError::Invalid {
                message: format!(
                    "conversation {id} has unanswered tool calls (`{}` to `{}` first): dispatch \
                     or refuse each before the next model call",
                    call.id, call.name
                ),
            });
        }
        Ok(())
    }

    /// The specs a `model.chat` offers: the agent's tools that the frame's set (from Imperium's
    /// record of the frame) allows, and the request's set too when it names one (`None`: the
    /// frame's offered set). Never a tool outside the frame's scope.
    pub(super) fn offered_specs(
        &self,
        frame: &FrameCtx,
        asked: Option<&::ratio::frame::ToolSet>,
    ) -> Vec<imperium_api::ToolSpec> {
        let Some(scope) = self.frames.scope_of(&frame.path) else {
            return Vec::new();
        };
        if self.dispatcher.is_none() {
            // Nothing could run a call the model made.
            return Vec::new();
        }
        self.tool_specs
            .iter()
            .filter(|t| scope.tools.allows(&t.name))
            .filter(|t| asked.is_none_or(|set| set.allows(&t.name)))
            .cloned()
            .collect()
    }

    /// The safe point before a model call on the main conversation: what waited is taken in,
    /// steering then background notices, framed as the native loop frames them. Returns the
    /// steering texts and the number of notices taken.
    pub(super) fn take_safe_point(&self) -> (Vec<String>, usize) {
        let Some(points) = &self.safe_points else {
            return (Vec::new(), 0);
        };
        let steering = points.steering();
        for text in &steering {
            let text = imperium_api::framing::defuse_harness_tags(text);
            self.append_main(
                "user",
                format!(
                    "<steering>
{text}
</steering>"
                ),
                Labels::NONE,
            );
        }
        let notices = points.notices();
        for text in &notices {
            let text = imperium_api::framing::defuse_harness_tags(text);
            self.append_main(
                "user",
                format!(
                    "<background-notice>
{text}
</background-notice>"
                ),
                Labels::NONE,
            );
        }
        (steering, notices.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An image is sent as an image part and counted as one image, not as its base64 text.
    #[test]
    fn an_image_is_sent_as_a_part_and_counted_by_the_image() {
        let url = format!("data:image/png;base64,{}", "A".repeat(400_000));
        let message = ConvMessage::new("user", "look", Labels::NONE);
        let plain = input_estimate(&[chat_message(&message)], &[]);
        let sent = [chat_message(&message.with_images(vec![url.clone()]))];
        let wire = sent[0].to_wire();
        assert_eq!(wire["content"][0]["text"], "look");
        assert_eq!(wire["content"][1]["type"], "image_url");
        assert_eq!(wire["content"][1]["image_url"]["url"], url.as_str());
        assert_eq!(
            input_estimate(&sent, &[]),
            plain + crate::breakdown::IMAGE_TOKENS
        );
    }
}
