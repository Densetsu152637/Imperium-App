//! Models: Ratio's model names to Imperium's chat clients, a rendered request to chat messages,
//! and the stream every model call goes through.
//!
//! A rendered request is sent as it is: [`Rendered::system`] is the system message (its parts
//! joined with blank lines) and each message one chat message with the same role and text.
//! Imperium adds nothing: no system prompt of its own, no tools, no framing. The stream counts
//! deltas and bytes and fails a reply past [`MAX_STREAM_DELTAS`] or [`MAX_STREAM_BYTES`]; a
//! cancelled request is dropped (the HTTP stream closes) and ends with the usage it spent.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Instant;

use ::ratio::Labels;
use ::ratio::frame::{Card, Location};
use ::ratio::host::{EffectCtx, HostError, Labelled, ModelStream, StreamItem, Usage};
use ::ratio::interp::prompt::{Rendered, Role};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use imperium_api::{ChatMessage, Effort, Priority, ToolCall as ApiToolCall, ToolSpec};
use imperium_models::{Enforced, RequestSeam, SeamCompletion, SeamSupport, TokenLogprob};
use imperium_protocol::session::SessionEvent;
use tokio::sync::mpsc;

use super::observe::{CallDone, Observer};
use crate::ResolvedModel;
use crate::runtime::{CallSpec, Held, ModelRuntime, Route, TurnHolders};

/// Where the session hears of what a model call did: the runtime's events (a local call's wait,
/// a finished call's telemetry, the booking of a charged failure), as the agent's.
type Emit = Arc<dyn Fn(SessionEvent) + Send + Sync>;

/// Whether the turn is over for its model calls: the user stopped the session or answered with a
/// plain No, or the turn was cancelled. Read where that is recorded. The cancellation of a call
/// follows it through the tasks between them, which a busy machine may run after the next request.
pub(crate) type TurnOver = Arc<dyn Fn() -> bool + Send + Sync>;

/// Told how an answered request carried the effort it was asked for (see
/// `SessionEffort::note_sent`): the model's spec, the effort, the answer.
pub(crate) type EffortNotes = Arc<dyn Fn(&str, Effort, &SeamCompletion) + Send + Sync>;

/// How a model's calls are made: through the session's model runtime, as one agent.
#[derive(Clone)]
pub(super) struct ModelCalls {
    pub(super) runtime: Arc<ModelRuntime>,
    /// The caller's name to a local model.
    pub(super) holder: String,
    /// The agent id events about the call carry.
    pub(super) agent: String,
    pub(super) priority: Priority,
    pub(super) emit: Emit,
    /// The holders a local model's calls are made under; none for an endpoint.
    pub(super) holders: Option<Arc<TurnHolders>>,
    /// Read right before each request is sent; none where no turn runs.
    pub(super) turn_over: Option<TurnOver>,
    /// Where the session keeps which effort its models were sent; none where it does not.
    pub(super) effort_notes: Option<EffortNotes>,
}

impl ModelCalls {
    /// Whether nothing more may be sent.
    pub(super) fn over(&self) -> bool {
        self.turn_over.as_ref().is_some_and(|over| over())
    }
}

/// A model a Ratio program may name.
#[derive(Clone)]
pub struct ModelEntry {
    /// The name programs use (`princeps`, a configured name).
    pub name: String,
    /// The model id the endpoint takes.
    pub model_id: String,
    /// The model's spec as the session's budgets know it (`eval:<id>`, `openai:<id>`): what
    /// [`crate::BudgetGate`] is asked about and usage is charged to.
    pub spec: String,
    pub location: Location,
    /// The card admission reads. `prices: None` on a hosted model is "no price configured",
    /// which Ratio refuses under any cost cap; a configured price of 0 is a price.
    pub card: Card,
    /// The model every call of this entry goes to, through [`ModelRuntime`]: a Ratio profile
    /// never talks to an endpoint itself.
    pub(super) model: ResolvedModel,
    /// What the model's client does with a request's seam, known from its kind.
    pub(super) support: SeamSupport,
    /// It is the model of the agent whose turn runs, not another one the program names: its
    /// calls have the agent's effort when the program asks for none.
    pub(super) agents_own: bool,
    /// Its model row is tagged `vision`: a request may carry images.
    pub vision: bool,
    pub(super) calls: ModelCalls,
}

impl ModelEntry {
    /// An entry for `model`, named `name`, whose calls go through `runtime`. Its spec, model id
    /// and location come from the model; they may be set after.
    pub fn new(name: &str, model: ResolvedModel, runtime: Arc<ModelRuntime>, card: Card) -> Self {
        let support = runtime.seam_support(&model);
        ModelEntry {
            name: name.to_owned(),
            model_id: model.model.clone(),
            spec: model.spec.clone(),
            location: if model.local {
                Location::Local
            } else {
                Location::Cloud
            },
            card,
            support,
            agents_own: false,
            vision: false,
            calls: ModelCalls {
                runtime,
                holder: String::new(),
                agent: imperium_protocol::session::ROOT_AGENT.to_owned(),
                priority: Priority::Interactive,
                emit: Arc::new(|_| {}),
                holders: None,
                turn_over: None,
                effort_notes: None,
            },
            model,
        }
    }

    /// Marks whether the model reads images, as its row's `vision` tag says.
    #[must_use]
    pub fn with_vision(mut self, vision: bool) -> Self {
        self.vision = vision;
        self
    }

    /// Makes the entry's calls as `agent` (holding local slots as `holder`, queued at
    /// `priority`), with the runtime's events told to `emit`.
    #[must_use]
    pub fn calling_as(
        mut self,
        agent: &str,
        holder: &str,
        priority: Priority,
        emit: Arc<dyn Fn(SessionEvent) + Send + Sync>,
    ) -> Self {
        self.calls.agent = agent.to_owned();
        self.calls.holder = holder.to_owned();
        self.calls.priority = priority;
        self.calls.emit = emit;
        self
    }

    /// Makes a local model's calls under a fresh set of holders for this entry's agent (see
    /// [`TurnHolders`]); an endpoint model has none. `own` is whether the model is the
    /// agent's own, which is called under the agent's holder; another model's holders are named
    /// after it and attached at its first call.
    #[must_use]
    pub fn with_turn_holders(mut self, own: bool) -> Self {
        self.calls.holders = self
            .calls
            .runtime
            .turn(&self.model, &self.calls.holder, own);
        self
    }

    /// Makes a local model's calls under `holders`, the turn's bounded set (see
    /// [`TurnHolders`]).
    #[must_use]
    pub(crate) fn with_holders(mut self, holders: Option<Arc<TurnHolders>>) -> Self {
        self.calls.holders = holders;
        self
    }

    /// Sends nothing for the entry's calls once `over` says the turn is.
    #[must_use]
    pub(crate) fn until(mut self, over: TurnOver) -> Self {
        self.calls.turn_over = Some(over);
        self
    }

    /// Whether the entry is the model of the agent whose turn runs.
    #[must_use]
    pub(crate) fn agents_own(mut self, own: bool) -> Self {
        self.agents_own = own;
        self
    }

    /// Tells `notes` how the entry's answered calls carried their effort.
    #[must_use]
    pub(crate) fn noting_effort(mut self, notes: Option<EffortNotes>) -> Self {
        self.calls.effort_notes = notes;
        self
    }

    /// Refuses a model that runs on this machine's runtime when the runtime is not there or does
    /// not know the model, before the call is admitted or sent.
    pub(super) fn refuse_unavailable(&self) -> Result<(), HostError> {
        if !self.model.local {
            return Ok(());
        }
        self.calls
            .runtime
            .local_available(&self.model)
            .map_err(|why| {
                HostError::unsupported(format!("the model `{}` cannot be called: {why}", self.name))
            })
    }

    /// The tokens the model's own tokenizer counts in `text`, when it has one that answers.
    pub(super) async fn count_tokens(&self, text: &str) -> Option<u64> {
        self.calls.runtime.count_tokens(&self.model, text).await
    }

    /// The tokens the model's server reads for `messages`, images included, when it can say
    /// exactly. A local model is asked under the holder its calls are made under.
    pub(super) async fn input_tokens(
        &self,
        messages: &serde_json::Value,
        estimate: u64,
    ) -> Result<Option<u64>, String> {
        let calls = &self.calls;
        if calls.over() {
            return Ok(None);
        }
        let held = match calls.holders.as_ref().filter(|_| self.model.local) {
            Some(holders) => Some(holders.take(Route::default()).await),
            None => None,
        };
        let spec = CallSpec {
            model: &self.model,
            holder: held.as_ref().map_or(calls.holder.as_str(), Held::holder),
            prompt_tokens: Some(u32::try_from(estimate).unwrap_or(u32::MAX)),
            uncapped: false,
            extra_reply: 0,
            expected_prompt: None,
            priority: calls.priority,
            agent: &calls.agent,
        };
        calls
            .runtime
            .input_tokens(spec, messages, &*calls.emit)
            .await
            .map_err(String::from)
    }

    /// The tokens the model's chat template renders for `messages`, when its server says.
    pub(super) async fn template_tokens(&self, messages: &serde_json::Value) -> Option<u64> {
        self.calls
            .runtime
            .template_tokens(&self.model, messages)
            .await
    }
}

impl std::fmt::Debug for ModelEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelEntry")
            .field("name", &self.name)
            .field("model_id", &self.model_id)
            .field("spec", &self.spec)
            .field("location", &self.location)
            .field("card", &self.card)
            .finish_non_exhaustive()
    }
}

/// Imperium's estimate where it has no tokenizer answer: four characters a token, as the
/// engine's context breakdowns estimate.
pub fn estimate_tokens(text: &str) -> u64 {
    u64::try_from(text.chars().count())
        .unwrap_or(u64::MAX)
        .div_ceil(4)
}

/// The text a rendered request holds, for counting: the system message and every message.
pub(super) fn rendered_text(rendered: &Rendered) -> String {
    let mut out = rendered.system_text();
    for m in &rendered.messages {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&m.text());
    }
    out
}

/// [`estimate_tokens`] of a rendered request's text, and its images counted by the image.
pub(super) fn estimate_rendered(rendered: &Rendered) -> u64 {
    let images = rendered
        .messages
        .iter()
        .flat_map(|m| m.parts.iter())
        .filter(|part| part.image.is_some())
        .count();
    estimate_tokens(&rendered_text(rendered))
        .saturating_add(images as u64 * crate::breakdown::IMAGE_TOKENS)
}

/// A rendered request as chat messages, sent as they are.
///
/// # Errors
///
/// A rendered `tool` message, which has no call to answer in a request Imperium did not make.
pub fn chat_messages(rendered: &Rendered) -> Result<Vec<ChatMessage>, HostError> {
    let mut messages = Vec::with_capacity(rendered.messages.len() + 1);
    let system = rendered.system_text();
    if !system.is_empty() {
        messages.push(ChatMessage::System { content: system });
    }
    for m in &rendered.messages {
        let text = m.text();
        messages.push(match m.role {
            Role::System => ChatMessage::System { content: text },
            // The text, then the images: a chat message holds them apart.
            Role::User => ChatMessage::User {
                content: text,
                images: m
                    .parts
                    .iter()
                    .filter_map(|part| part.image.as_ref())
                    .map(|image| {
                        let data = STANDARD.encode(image.bytes());
                        format!("data:{};base64,{data}", image.mime())
                    })
                    .collect(),
            },
            Role::Assistant => ChatMessage::Assistant {
                content: Some(text),
                tool_calls: Vec::new(),
            },
            Role::Tool => {
                return Err(HostError::Invalid {
                    message: "a rendered tool message answers no call of this request".to_owned(),
                });
            }
        });
    }
    Ok(messages)
}

/// The cost of `input` and `output` tokens at the card's prices (micro-units per million
/// tokens), 0 for a local or unpriced model.
pub(super) fn cost_of(card: &Card, input: u64, output: u64) -> u64 {
    if card.local {
        return 0;
    }
    let Some(prices) = card.prices else {
        return 0;
    };
    let micros = u128::from(input) * u128::from(prices.input)
        + u128::from(output) * u128::from(prices.output);
    u64::try_from(micros / 1_000_000).unwrap_or(u64::MAX)
}

/// Where a stream's usage is charged: the session's budgets (Imperium's ledger) besides the
/// frame's ledger, which Ratio charges itself.
pub trait UsageSink: Send + Sync {
    /// A model call to `spec` used `usage` (also a cancelled or failed one).
    fn charge(&self, spec: &str, usage: &Usage);
    /// The same, with how long the call took; told once per call, in place of
    /// [`charge`](Self::charge), which it calls unless a sink wants the time too.
    fn charge_call(&self, spec: &str, usage: &Usage, _duration: std::time::Duration) {
        self.charge(spec, usage);
    }
    /// [`charge_call`](Self::charge_call) that also names the model id the call went to, which
    /// it calls unless a sink wants the id too.
    fn charge_model_call(
        &self,
        spec: &str,
        _model_id: &str,
        usage: &Usage,
        duration: std::time::Duration,
    ) {
        self.charge_call(spec, usage, duration);
    }
}

/// Resolves at `at`, or never. Only polled inside a task on Imperium's runtime.
pub(super) async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await,
        None => std::future::pending::<()>().await,
    }
}

/// A task on Imperium's runtime, awaited from whatever executor polls the host's future, and
/// aborted when dropped (when `abort_on_drop`).
pub(super) struct Task<T> {
    pub(super) handle: tokio::task::JoinHandle<T>,
    pub(super) abort_on_drop: bool,
}

impl<T> Future for Task<T> {
    type Output = Result<T, tokio::task::JoinError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.handle).poll(cx)
    }
}

impl<T> Drop for Task<T> {
    fn drop(&mut self) {
        if self.abort_on_drop {
            self.handle.abort();
        }
    }
}

/// What a stream request needs.
pub(super) struct StreamRequest {
    pub(super) entry: ModelEntry,
    pub(super) messages: Vec<ChatMessage>,
    /// The tools the request offers the model (a `model.chat`'s; empty for every other).
    pub(super) tools: Vec<ToolSpec>,
    pub(super) max_tokens: Option<u64>,
    /// Whether `max_tokens` is the program's own, not the model's limit Ratio filled in.
    pub(super) own_cap: bool,
    /// How the call may think.
    pub(super) thinking: super::thinking::Thinking,
    /// The request's input as Imperium counts it, for the usage of a reply whose provider
    /// reported none.
    pub(super) input_estimate: u64,
    pub(super) labels: Labels,
    pub(super) usage: Option<Arc<dyn UsageSink>>,
    /// The request's seam: schema, log probabilities, temperature, tool choice.
    pub(super) seam: RequestSeam,
    /// A raw completion: this text, sent on the completions route with no chat template.
    pub(super) raw: Option<String>,
    /// Where the reply's log probabilities and enforcement are left for the caller.
    pub(super) extras: Arc<Mutex<Extras>>,
    /// A harness agent's call, reported to the session as it starts and ends.
    pub(super) observe: Option<Observe>,
    /// For a local model: the prompt's estimated tokens, which its slot reserves room for.
    pub(super) prompt_tokens: Option<u32>,
    /// For a local model: which holder the call prefers.
    pub(super) route: Route,
    /// Accounting for the exact conversation request, when it belongs to a session agent.
    pub(super) context: Option<super::accounting::RequestContext>,
    /// A `model.chat`'s: what a second request after an empty answer is checked against.
    pub(super) ask_again: Option<super::call::AskAgain>,
    /// The loop watch of `model.generate_watched`, fed the reasoning as it streams.
    pub(super) loop_watch: Option<::ratio::host::LoopWatch>,
}

impl StreamRequest {
    /// Tells the session how `sent`, the answer to this request, carried the effort it was asked
    /// for. Not for a raw completion, which carries none, nor for a call of a local model with its
    /// thinking off, which is sent none. A program that turns thinking off for any other model
    /// asks for the low effort instead (`thinking_for`), and that is recorded as it was sent.
    pub(super) fn note_effort(&self, sent: &SeamCompletion) {
        if self.raw.is_none()
            && !self.thinking.off
            && let (Some(note), Some(effort)) =
                (&self.entry.calls.effort_notes, self.thinking.effort)
        {
            note(&self.entry.spec, effort, sent);
        }
    }
}

/// Who is told of one model call, and as whom.
pub(super) struct Observe {
    pub(super) observer: Arc<dyn Observer>,
    pub(super) agent: String,
    pub(super) harness: String,
    pub(super) model: String,
}

impl Observe {
    pub(super) fn done(&self, item: &StreamItem, started: std::time::Instant) {
        let (usage, finish) = match item {
            StreamItem::End(end) => (end.usage, end.finish.name()),
            StreamItem::Failed(_, usage) => (usage.unwrap_or_default(), "failed"),
            StreamItem::Delta(_) => return,
        };
        self.observer.call_completed(&CallDone {
            agent: self.agent.clone(),
            harness: self.harness.clone(),
            model: self.model.clone(),
            usage,
            finish,
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        });
    }
}

/// What a reply carried beyond its text, kept for whoever collects the stream.
#[derive(Debug, Default)]
pub(super) struct Extras {
    pub(super) tokens: Option<Vec<TokenLogprob>>,
    pub(super) enforced: Option<Enforced>,
    /// The tool calls the model made, in its order.
    pub(super) tool_calls: Vec<ApiToolCall>,
    /// The prompt's size as the provider reported it, when the request went out as it was given.
    pub(super) prompt: Option<u64>,
    /// The loop the call's watch reported.
    pub(super) loop_signal: Option<::ratio::host::LoopSignal>,
    /// The server refused the prompt as larger than its context.
    pub(super) overflow: Option<Overflow>,
}

/// What a context-overflow refusal said.
#[derive(Debug)]
pub(super) struct Overflow {
    /// The window the server reported.
    pub(super) limit: Option<u64>,
    /// The prompt's size as it counted it.
    pub(super) prompt: Option<u64>,
    /// What the refused call was charged.
    pub(super) usage: Usage,
}

/// The stream [`super::RatioHost`] gives Ratio: the chat client's stream, run on Imperium's
/// runtime, read through a channel.
pub(super) struct HostStream {
    pub(super) extras: Arc<Mutex<Extras>>,
    rx: mpsc::UnboundedReceiver<StreamItem>,
    _task: Task<()>,
    done: bool,
}

impl ModelStream for HostStream {
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<StreamItem> {
        if self.done {
            // Nothing after an end or a failure.
            return Poll::Pending;
        }
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(item)) => {
                if !matches!(item, StreamItem::Delta(_)) {
                    self.done = true;
                }
                Poll::Ready(item)
            }
            Poll::Ready(None) => {
                self.done = true;
                Poll::Ready(StreamItem::Failed(
                    HostError::ModelFailed {
                        message: Labelled::plain("the model stream ended without an end".into()),
                    },
                    None,
                ))
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

/// Starts `req` on `runtime` and returns the stream that reads it. Every delta carries the
/// request's labels.
pub(super) fn start(
    runtime: &tokio::runtime::Handle,
    cx: EffectCtx,
    req: StreamRequest,
) -> HostStream {
    let (tx, rx) = mpsc::unbounded_channel();
    let extras = Arc::clone(&req.extras);
    let handle = runtime.spawn(super::call::run(cx, req, tx));
    HostStream {
        extras,
        rx,
        _task: Task {
            handle,
            abort_on_drop: true,
        },
        done: false,
    }
}

/// The latest usage a stream reported, kept for a caller that reads it after the end (tests).
#[derive(Debug, Default)]
pub struct LastUsage(Mutex<Vec<(String, Usage)>>);

impl LastUsage {
    /// Every charge so far, in order.
    pub fn charges(&self) -> Vec<(String, Usage)> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl UsageSink for LastUsage {
    fn charge(&self, spec: &str, usage: &Usage) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((spec.to_owned(), *usage));
    }
}
