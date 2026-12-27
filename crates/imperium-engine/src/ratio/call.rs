//! One model call of a Ratio program: the attempts it takes, what each is charged, and how its
//! stream ends.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use ::ratio::frame::{
    Admission, Amounts, Ledgers, MIN_REPLY_TOKENS, ModelCall, NodeId, Reservation,
};
use ::ratio::host::{
    EffectCtx, Finish, HostError, Labelled, MAX_STREAM_BYTES, MAX_STREAM_DELTAS, StreamEnd,
    StreamItem, Usage,
};
use ::ratio::host::{LoopAction, LoopDetector, LoopSignal};
use imperium_api::Effort;
use imperium_models::{ChatRequest, ModelError, RawRequest, SeamCompletion, StreamDelta};
use imperium_protocol::session::SessionEvent;
use tokio::sync::mpsc;

use super::models::{Extras, ModelEntry, Overflow, StreamRequest, UsageSink, cost_of, sleep_until};
use super::resend::{CallState, at_reply_limit};
use crate::compact::ladder;
use crate::runtime::{CallError, CallSpec, CallTicket, Held};
use crate::thinking::{ThinkingWatch, most_tokens};
use crate::{BudgetGate, BudgetVerdict};

/// What a turn's `model.chat` calls have asked so far.
#[derive(Debug, Default)]
pub(super) struct TurnRequests {
    made: AtomicU32,
    asked_again: AtomicBool,
    summaries: AtomicU32,
    summaries_failed: AtomicU32,
    blocked: AtomicBool,
}

impl TurnRequests {
    /// A `model.chat` sends its request.
    pub(super) fn count(&self) {
        self.made.fetch_add(1, Ordering::SeqCst);
    }

    /// How many requests the turn has sent.
    pub(super) fn made(&self) -> u32 {
        self.made.load(Ordering::SeqCst)
    }

    /// Whether the turn may ask for another summary.
    pub(super) fn may_summarise(&self) -> bool {
        ladder::may_summarise(
            self.summaries.load(Ordering::SeqCst),
            self.summaries_failed.load(Ordering::SeqCst),
        )
    }

    /// How many summary calls the turn has left.
    pub(super) fn summaries_left(&self) -> u32 {
        ladder::MAX_SUMMARY_CALLS.saturating_sub(self.summaries.load(Ordering::SeqCst))
    }

    pub(super) fn summary_asked(&self) {
        self.summaries.fetch_add(1, Ordering::SeqCst);
    }

    /// A summary failed, or freed too little.
    pub(super) fn summary_failed(&self) {
        self.summaries_failed.fetch_add(1, Ordering::SeqCst);
    }

    /// A call was not sent: its conversation does not fit the window.
    pub(super) fn block(&self) {
        self.blocked.store(true, Ordering::SeqCst);
    }

    pub(super) fn blocked(&self) -> bool {
        self.blocked.load(Ordering::SeqCst)
    }

    /// A new turn.
    pub(super) fn clear(&self) {
        self.summaries.store(0, Ordering::SeqCst);
        self.summaries_failed.store(0, Ordering::SeqCst);
        self.blocked.store(false, Ordering::SeqCst);
        self.made.store(0, Ordering::SeqCst);
        self.asked_again.store(false, Ordering::SeqCst);
    }
}

/// The limits a `model.chat` must find room under to ask again after an empty answer.
#[derive(Clone, Debug)]
pub(super) struct AskAgain {
    pub(super) turn: Arc<TurnRequests>,
    /// `agents.max_steps`; 0 is no cap.
    pub(super) max_steps: u32,
    pub(super) gate: Option<Arc<dyn BudgetGate>>,
    /// The calling frame's ledger.
    pub(super) ledgers: Ledgers,
    pub(super) node: NodeId,
}

impl AskAgain {
    /// Takes room for the turn's one second request, or `None` when a limit leaves none. A
    /// budget that would ask the user leaves none: a Ratio turn cannot wait for the answer.
    fn take(&self, req: &StreamRequest) -> Option<SecondRequest> {
        if self.max_steps != 0 && self.turn.made.load(Ordering::SeqCst) >= self.max_steps {
            return None;
        }
        if let Some(gate) = &self.gate
            && gate.check(&req.entry.spec) != BudgetVerdict::Go
        {
            return None;
        }
        // Admitted as Ratio admitted the first: a call, its input and its whole reply.
        let call = ModelCall {
            input: req.input_estimate,
            max_tokens: req.max_tokens,
            card: req.entry.card,
            min_reply: MIN_REPLY_TOKENS,
        };
        let Admission::Admitted(reservation) = self.ledgers.admit_model(self.node, &call) else {
            return None;
        };
        let most = req.entry.card.max_output;
        let asked = req
            .max_tokens
            .map(|asked| most.map_or(asked, |most| asked.min(most)));
        // Less room than the request asks for is no room: it is sent as it was.
        let short = matches!((asked, reservation.max_tokens), (Some(a), Some(left)) if left < a);
        if short || self.turn.asked_again.swap(true, Ordering::SeqCst) {
            let _ = self.ledgers.cancel(&reservation);
            return None;
        }
        self.turn.count();
        Some(SecondRequest {
            ledgers: self.ledgers.clone(),
            reservation,
        })
    }
}

/// A second request's place in the frame's ledger. Its tokens and cost reach the ledger with
/// the call's reply; the model call is counted when this drops.
struct SecondRequest {
    ledgers: Ledgers,
    reservation: Reservation,
}

impl Drop for SecondRequest {
    fn drop(&mut self) {
        let used = Amounts {
            model_calls: 1,
            ..Amounts::default()
        };
        let _ = self.ledgers.complete(&self.reservation, used);
    }
}

/// How the request's future ended.
pub(super) enum Ended<T> {
    Done(T),
    /// A local model's thinking passed its allowance or repeated itself, and was ended.
    Thought,
    /// The loop watch stopped the request; what the server had reported for it, if it had.
    Looped(Option<imperium_api::Usage>),
    /// The runtime had no client for the call.
    Closed(CallError),
    Over,
    Cancelled,
    Deadline,
}

/// What the stream delivered so far, over all of the call's attempts, and what the current one
/// thought.
#[derive(Default)]
pub(super) struct Counts {
    deltas: AtomicU64,
    bytes: AtomicU64,
    chars: AtomicU64,
    over: AtomicBool,
    /// When the attempt's first delta arrived, reasoning included.
    first: Mutex<Option<Instant>>,
    /// The text delivered.
    said: Mutex<String>,
    thinking: Mutex<ThinkingWatch>,
    /// A watched call's detector for the current attempt. It holds hashes of words, never the
    /// reasoning.
    detector: Mutex<Option<(LoopAction, LoopDetector)>>,
    /// The loop found, and what the watch said to do with it. It outlives the attempt.
    looped: Mutex<Option<(LoopSignal, LoopAction)>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Counts {
    /// Starts an attempt, whose reasoning `thinking` counts.
    fn begin(&self, thinking: ThinkingWatch) {
        *lock(&self.first) = None;
        *lock(&self.thinking) = thinking;
    }

    /// Counts a fragment of reasoning; `false` once the thinking is to be ended.
    fn think(&self, text: &str) -> bool {
        lock(&self.first).get_or_insert_with(Instant::now);
        let found = lock(&self.detector)
            .as_mut()
            .and_then(|(action, detector)| detector.push(text).map(|signal| (signal, *action)));
        let mut thinking = lock(&self.thinking);
        let go_on = thinking.take(text);
        let Some(found) = found else {
            return go_on;
        };
        *lock(&self.looped) = Some(found);
        // Ended as repeating, so that a resend carries none of the reasoning.
        thinking.stop_repeating();
        false
    }

    /// Watches the current attempt's reasoning for a loop, when `action` says what to do.
    fn watch_loops(&self, action: Option<LoopAction>) {
        *lock(&self.detector) = action.map(|action| (action, LoopDetector::new()));
    }

    /// The loop the watch reported, if it did.
    fn signal(&self) -> Option<LoopSignal> {
        lock(&self.looped).map(|(signal, _)| signal)
    }

    /// What the watch said to do with the loop it reported.
    fn looped(&self) -> Option<LoopAction> {
        lock(&self.looped).map(|(_, action)| action)
    }

    /// The current attempt's reasoning.
    pub(super) fn thinking(&self) -> MutexGuard<'_, ThinkingWatch> {
        lock(&self.thinking)
    }

    /// The text the program was given so far.
    pub(super) fn said(&self) -> String {
        lock(&self.said).clone()
    }

    /// Whether the program was given any text.
    pub(super) fn delivered(&self) -> bool {
        self.deltas.load(Ordering::SeqCst) > 0
    }

    /// Counts one delta; `false` once it passes a bound (and it is not delivered).
    fn take(&self, text: &str) -> bool {
        if self.over.load(Ordering::SeqCst) {
            return false;
        }
        let deltas = self.deltas.fetch_add(1, Ordering::SeqCst) + 1;
        let bytes = self.bytes.fetch_add(text.len() as u64, Ordering::SeqCst) + text.len() as u64;
        if deltas > MAX_STREAM_DELTAS as u64 || bytes > MAX_STREAM_BYTES as u64 {
            self.over.store(true, Ordering::SeqCst);
            return false;
        }
        self.chars
            .fetch_add(text.chars().count() as u64, Ordering::SeqCst);
        lock(&self.first).get_or_insert_with(Instant::now);
        lock(&self.said).push_str(text);
        true
    }

    fn text_estimate(&self) -> u64 {
        self.chars.load(Ordering::SeqCst).div_ceil(4)
    }
}

/// Charges a request's usage once: what the stream reported, or, when the request ends without
/// a report (its future dropped, its task aborted), Imperium's estimate of the input and of the
/// text received. The runtime's telemetry event for the call goes out with the charge.
struct Charge {
    sink: Option<Arc<dyn UsageSink>>,
    entry: ModelEntry,
    input: u64,
    counts: Arc<Counts>,
    /// The estimate of the text earlier attempts delivered, which they were charged for.
    earlier: u64,
    started: std::time::Instant,
    /// How long the call waited for the runtime to open it.
    queue_wait: Option<std::time::Duration>,
    /// What the provider reported, for the event; else the charge's own counts.
    reported: Option<imperium_api::Usage>,
    /// The attempt's actual reply limit, for its context breakdown.
    reserved_output: Option<u32>,
    done: bool,
}

impl Charge {
    fn new(req: &StreamRequest, counts: &Arc<Counts>) -> Self {
        Charge {
            sink: req.usage.clone(),
            entry: req.entry.clone(),
            input: req.input_estimate,
            counts: Arc::clone(counts),
            earlier: counts.text_estimate(),
            started: Instant::now(),
            queue_wait: None,
            reported: None,
            reserved_output: None,
            done: false,
        }
    }

    /// The estimate: the input as counted at the start, the text and the reasoning this attempt
    /// gave so far.
    fn estimate(&self) -> Usage {
        let text = self.counts.text_estimate().saturating_sub(self.earlier);
        let output = text + self.counts.thinking().tokens();
        Usage {
            input_tokens: self.input,
            output_tokens: output,
            cost: cost_of(&self.entry.card, self.input, output),
        }
    }

    fn charge(&mut self, usage: &Usage) {
        self.charge_with(usage, true);
    }

    /// Charges an attempt the call goes on after, by what the server reported for it when it
    /// did, and gives what it was charged.
    fn charge_attempt(&mut self, ended: &Attempted) -> Usage {
        let reported = match ended {
            Ended::Done(Ok(sent)) => sent.completion.usage,
            _ => None,
        };
        let usage = match reported {
            Some(reported) => self.reported_usage(reported),
            None => self.estimate(),
        };
        self.charge(&usage);
        usage
    }

    /// The usage the server reported, kept for the event.
    fn reported_usage(&mut self, reported: imperium_api::Usage) -> Usage {
        self.reported = Some(reported);
        let (input, output) = (reported.prompt_tokens, reported.completion_tokens);
        Usage {
            input_tokens: input,
            output_tokens: output,
            cost: cost_of(&self.entry.card, input, output),
        }
    }

    /// Charges the usage to the sink only, telling the session nothing: a call that failed
    /// reports no `ModelCallCompleted` of its own, as the native loop's does not. What a
    /// gateway charged for it is booked separately.
    fn charge_quietly(&mut self, usage: &Usage) {
        self.charge_with(usage, false);
    }

    fn charge_with(&mut self, usage: &Usage, tell: bool) {
        if self.done {
            return;
        }
        self.done = true;
        if let Some(sink) = &self.sink {
            sink.charge_model_call(
                &self.entry.spec,
                &self.entry.model_id,
                usage,
                self.started.elapsed(),
            );
        }
        if !tell {
            return;
        }
        let reported = self.reported.take().unwrap_or(imperium_api::Usage {
            prompt_tokens: usage.input_tokens,
            completion_tokens: usage.output_tokens,
            ..imperium_api::Usage::default()
        });
        let first = *self
            .counts
            .first
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let calls = &self.entry.calls;
        (calls.emit)(calls.runtime.completed(
            &self.entry.model,
            &reported,
            self.started,
            first,
            self.queue_wait,
        ));
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        if !self.done {
            let usage = self.estimate();
            self.charge(&usage);
        }
    }
}

/// How the one attempt at a call ended.
pub(super) type Attempted = Ended<Result<SeamCompletion, ModelError>>;

/// Why a call got no ticket.
enum NotOpened {
    Cancelled,
    Deadline,
    Closed(CallError),
}

impl NotOpened {
    fn into_ended(self) -> Attempted {
        match self {
            NotOpened::Cancelled => Ended::Cancelled,
            NotOpened::Deadline => Ended::Deadline,
            NotOpened::Closed(error) => Ended::Closed(error),
        }
    }
}

/// What a call holds while it runs: the holder it is made under (a local model's turn holders),
/// then the ticket. The ticket is declared last so it drops first, freeing the slot before the
/// holder and the session's place on the model.
type Opened = (Option<Held>, CallTicket);

/// Takes a holder for a local model's call and opens its ticket, raced against the call's
/// cancellation and deadline. A call that asks for more reply than the lease reserved opens
/// again uncapped before anything is sent, at most once per call.
async fn open_for(
    cx: &EffectCtx,
    req: &StreamRequest,
    state: &mut CallState,
) -> Result<Opened, NotOpened> {
    let calls = &req.entry.calls;
    let held = match calls.holders.as_ref().filter(|_| req.entry.model.local) {
        Some(holders) => tokio::select! {
            held = holders.take(req.route) => Some(held),
            () = cx.cancel.cancelled() => return Err(NotOpened::Cancelled),
            () = sleep_until(cx.deadline) => return Err(NotOpened::Deadline),
        },
        None => None,
    };
    let holder = held.as_ref().map_or(calls.holder.as_str(), Held::holder);
    let mut ticket = open_ticket(cx, req, holder, state).await?;
    if req.entry.model.local
        && !state.uncapped
        && !state.reopened
        && ticket.reservation_short(req.max_tokens)
    {
        drop(ticket);
        state.reopened = true;
        state.uncapped = true;
        ticket = open_ticket(cx, req, holder, state).await?;
    }
    Ok((held, ticket))
}

/// One ticket on the runtime for the call, under `holder`.
async fn open_ticket(
    cx: &EffectCtx,
    req: &StreamRequest,
    holder: &str,
    state: &CallState,
) -> Result<CallTicket, NotOpened> {
    let calls = &req.entry.calls;
    let spec = CallSpec {
        model: &req.entry.model,
        holder,
        prompt_tokens: req
            .prompt_tokens
            .map(|tokens| tokens.saturating_add(state.extra_prompt)),
        uncapped: state.uncapped,
        extra_reply: state.extra_reply(req),
        expected_prompt: None,
        priority: calls.priority,
        agent: &calls.agent,
    };
    // A call already taken back opens nothing, so the cancellation is looked at first.
    tokio::select! {
        biased;
        () = cx.cancel.cancelled() => Err(NotOpened::Cancelled),
        opened = calls.runtime.open(spec, &*calls.emit) => opened.map_err(NotOpened::Closed),
        () = sleep_until(cx.deadline) => Err(NotOpened::Deadline),
    }
}

/// The `max_tokens` a request is sent with. A local model's is its program's own, or the
/// lease's reservation when the program set none (a reply that reservation cuts short is the
/// local model's, not the program's: `state.cut` says so). With the model's own reply limit, which
/// Ratio filled in, the whole reservation is sent: it holds the thinking beside the answer.
fn max_tokens_to_send(
    req: &StreamRequest,
    ticket: &CallTicket,
    state: &mut CallState,
) -> Option<u32> {
    if state.whole {
        return None;
    }
    let asked = req.max_tokens.map(|m| u32::try_from(m).unwrap_or(u32::MAX));
    if !req.entry.model.local {
        // For a model with no reply limit of its own, Ratio fills in the whole window when the
        // program set none. The native loop sends no cap then, and a hosted server may refuse
        // one that leaves the prompt no room.
        let card = &req.entry.card;
        let filled = !req.own_cap && card.max_output.is_none() && req.max_tokens == card.window;
        return asked.filter(|_| !filled);
    }
    if state.uncapped {
        return asked.map(|asked| with_thinking(req, state, asked));
    }
    match (ticket.max_tokens(), asked) {
        (Some(room), Some(_)) if at_reply_limit(req) => Some(room),
        (Some(room), Some(asked)) => Some(asked.min(room)),
        (Some(room), None) => {
            state.cut = true;
            Some(room)
        }
        (None, asked) => asked.map(|asked| with_thinking(req, state, asked)),
    }
}

/// `asked`, the model's reply limit, and what the call may think beyond it, on a lease that sets
/// no cap: as far as the window goes, since some servers refuse a request for more.
fn with_thinking(req: &StreamRequest, state: &CallState, asked: u32) -> u32 {
    let more = asked.saturating_add(state.extra_reply(req));
    let prompt = req
        .prompt_tokens
        .unwrap_or(0)
        .saturating_add(state.extra_prompt);
    let left = most_tokens(Some(more), req.entry.card.window, prompt);
    left.and_then(|left| u32::try_from(left).ok())
        .map_or(more, |left| left.max(asked))
}

/// Opens a ticket on the runtime and sends the request on its client, until the reply ends, the
/// stream passes a bound, a local model's thinking is ended, the call is cancelled or its deadline
/// passes.
async fn attempt(
    cx: &EffectCtx,
    req: &StreamRequest,
    counts: &Arc<Counts>,
    tx: &mpsc::UnboundedSender<StreamItem>,
    charged: &mut Charge,
    state: &mut CallState,
) -> Attempted {
    state.cut = false;
    counts.begin(ThinkingWatch::counting());
    // An attempt with thinking off is not watched: it is the answer the watch forced.
    counts.watch_loops(req.loop_watch.filter(|_| !state.quiet).map(|w| w.action));
    let (_held, ticket) = match open_for(cx, req, state).await {
        Ok(opened) => opened,
        Err(not_opened) => return not_opened.into_ended(),
    };
    charged.queue_wait = ticket.queue_wait();
    let over = Arc::new(tokio::sync::Notify::new());
    let labels = req.labels;
    let max_tokens = max_tokens_to_send(req, &ticket, state);
    charged.reserved_output = max_tokens;
    if req.entry.model.local {
        let most = most_tokens(
            max_tokens,
            req.entry.card.window,
            req.prompt_tokens
                .unwrap_or(0)
                .saturating_add(state.extra_prompt),
        );
        let allowance = req.thinking.allowance;
        let watch = ThinkingWatch::local(allowance.map(|a| a.within(most)));
        // A watched call's loops are the watch's to find; the token allowance still holds.
        counts.begin(if req.loop_watch.is_some() {
            watch.without_repeat_check()
        } else {
            watch
        });
    }
    let request = ChatRequest {
        model: &req.entry.model_id,
        messages: state.messages.as_deref().unwrap_or(&req.messages),
        tools: &req.tools,
        slot: ticket.slot(),
        max_tokens,
        effort: if state.quiet {
            Some(Effort::Low)
        } else {
            req.thinking.effort
        },
    };
    let mut seam = req.seam.clone();
    seam.thinking_off = state.quiet || req.thinking.off;
    let muted = state.muted;
    let deliver = tx.clone();
    let seen = Arc::clone(counts);
    let stop = Arc::clone(&over);
    let on_text = move |text: &str| {
        if text.is_empty() || muted {
            return;
        }
        if seen.take(text) {
            let _ = deliver.send(StreamItem::Delta(Labelled::new(text.to_owned(), labels)));
        } else {
            stop.notify_one();
        }
    };
    let mut on_delta = |d: StreamDelta<'_>| match d {
        StreamDelta::Text(text) => on_text(text),
        StreamDelta::Thinking(text) => {
            if !counts.think(text) {
                over.notify_one();
            }
        }
    };
    let mut on_raw = |text: &str| on_text(text);
    // The last look before the request goes out, at the first one and at every resend.
    if req.entry.calls.over() {
        return Ended::Cancelled;
    }
    let client = Arc::clone(&ticket.client);
    let mut work = match &req.raw {
        Some(prompt) => client.stream_raw(
            RawRequest {
                model: &req.entry.model_id,
                prompt,
                max_tokens,
                slot: ticket.slot(),
            },
            &seam,
            &mut on_raw,
        ),
        None => client.stream_seam(request, &seam, &mut on_delta),
    };
    // The cancellation first: the request is sent when `work` is first polled.
    tokio::select! {
        biased;
        () = cx.cancel.cancelled() => Ended::Cancelled,
        r = &mut work => {
            if let Ok(sent) = &r && !state.quiet {
                req.note_effort(sent);
            }
            Ended::Done(r)
        }
        () = over.notified() => if counts.over.load(Ordering::SeqCst) {
            Ended::Over
        } else if counts.looped() == Some(LoopAction::Stop) {
            Ended::Looped(None)
        } else {
            Ended::Thought
        },
        () = sleep_until(cx.deadline) => Ended::Deadline,
    }
    // `work` and the ticket drop here: a stopped request's HTTP stream closes, a local slot is
    // freed.
}

pub(super) async fn run(cx: EffectCtx, req: StreamRequest, tx: mpsc::UnboundedSender<StreamItem>) {
    let started = std::time::Instant::now();
    if let Some(o) = &req.observe {
        o.observer.call_started(&o.agent, &o.harness, &o.model);
    }
    let tell = |item: &StreamItem| {
        if let Some(o) = &req.observe {
            o.done(item, started);
        }
    };
    let counts = Arc::new(Counts::default());
    let mut retried = false;
    let mut state = CallState::default();
    let mut spent = Usage::default();
    let mut second = None;
    let mut overflow = None;
    let item = loop {
        // Charged once per attempt whatever happens next, a dropped request included.
        let mut charged = Charge::new(&req, &counts);
        let ended = attempt(&cx, &req, &counts, &tx, &mut charged, &mut state).await;
        // A reply that came back whole before the request could be ended: stopped all the same,
        // or, with no answer in it, sent again as the watch asks.
        let ended = match (ended, counts.looped()) {
            (Ended::Done(Ok(sent)), Some(LoopAction::Stop)) => Ended::Looped(sent.completion.usage),
            (Ended::Done(Ok(sent)), Some(LoopAction::ForceAnswer))
                if !state.quiet
                    && sent.completion.text.is_empty()
                    && sent.completion.tool_calls.is_empty() =>
            {
                Ended::Thought
            }
            (ended, _) => ended,
        };
        if let Ended::Done(Err(error)) = &ended {
            // What the gateway charged for a call that failed anyway is booked.
            let calls = &req.entry.calls;
            for event in calls.runtime.failed(&req.entry.spec, error) {
                (calls.emit)(event);
            }
            // A charged conflict before any delta is sent once more, the first attempt charged.
            if error.is_charged_conflict() && !retried && counts.deltas.load(Ordering::SeqCst) == 0
            {
                retried = true;
                let usage = charged.estimate();
                charged.charge_quietly(&usage);
                add_usage(&mut spent, &usage);
                *req.extras.lock().unwrap_or_else(PoisonError::into_inner) = Extras::default();
                continue;
            }
        }
        if let Some(message) = state.go_on(&ended, &req, &counts) {
            add_usage(&mut spent, &charged.charge_attempt(&ended));
            *lock(&req.extras) = Extras::default();
            (req.entry.calls.emit)(SessionEvent::Notice { message });
            continue;
        }
        if resend_uncapped(&ended, &req, &counts, &mut state) {
            let usage = charged.estimate();
            charged.charge_quietly(&usage);
            add_usage(&mut spent, &usage);
            *req.extras.lock().unwrap_or_else(PoisonError::into_inner) = Extras::default();
            continue;
        }
        let ended = state.keep_answer(ended);
        // A chat answer with neither text nor a tool call is asked for once more, where the
        // turn's limits leave room for it; nothing of it reached the program. One cut at its
        // length limit has its own resend, and thinking that was ended has its own second try
        // (`CallState::go_on`).
        if let Ended::Done(Ok(sent)) = &ended
            && let Some(ask) = &req.ask_again
            && !counts.delivered()
            && sent.completion.text.trim().is_empty()
            && sent.completion.tool_calls.is_empty()
        {
            if sent.completion.finish_reason.as_deref() != Some("length") {
                // Charged first, so the session's budgets have it when they are asked. With no
                // second request, the call ends on this attempt and it is not charged again.
                let used = charged.charge_attempt(&ended);
                // The call was taken back meanwhile (the user's No, a stop): nothing more is
                // asked of the model.
                if cx.cancel.is_cancelled() || req.entry.calls.over() {
                    break StreamItem::End(StreamEnd {
                        usage: used,
                        finish: Finish::Cancelled,
                    });
                }
                if let Some(taken) = ask.take(&req) {
                    second = Some(taken);
                    add_usage(&mut spent, &used);
                    *lock(&req.extras) = Extras::default();
                    continue;
                }
            }
            (req.entry.calls.emit)(SessionEvent::Notice {
                message: crate::turn_message::NO_ANSWER_NOTICE.to_string(),
            });
        }
        // A refused size is for the caller to fit to, while nothing of a reply was streamed.
        if let Ended::Done(Err(error)) = &ended
            && error.is_prompt_too_large()
            && counts.deltas.load(Ordering::SeqCst) == 0
        {
            overflow = Some(Overflow {
                limit: error.context_limit(),
                prompt: error.refused_prompt_tokens(),
                usage: Usage::default(),
            });
        }
        break settle(ended, charged, &req, &counts, &tx, &state);
    };
    // The program's own budget pays for every attempt, resends included: `spent` holds what the
    // earlier ones were charged.
    let item = with_spent(item, &spent);
    lock(&req.extras).loop_signal = counts.signal();
    if let Some(mut overflow) = overflow {
        if let StreamItem::Failed(_, Some(usage)) = &item {
            overflow.usage = *usage;
        }
        lock(&req.extras).overflow = Some(overflow);
    }
    // Before the program reads the reply, so its ledger counts both requests by then.
    drop(second);
    tell(&item);
    let _ = tx.send(item);
}

fn add_usage(total: &mut Usage, usage: &Usage) {
    total.input_tokens += usage.input_tokens;
    total.output_tokens += usage.output_tokens;
    total.cost += usage.cost;
}

/// The call's last item with what its earlier attempts used added.
fn with_spent(mut item: StreamItem, spent: &Usage) -> StreamItem {
    match &mut item {
        StreamItem::End(end) => add_usage(&mut end.usage, spent),
        StreamItem::Failed(_, Some(usage)) => add_usage(usage, spent),
        StreamItem::Failed(_, None) | StreamItem::Delta(_) => {}
    }
    item
}

/// Whether a local call that got nothing back (its reply cut at the reservation with no text,
/// or its context full) is sent once more on a lease with no reservation. Only before any delta
/// reached the program, and only once per call, the first uncapped open included.
fn resend_uncapped(
    ended: &Attempted,
    req: &StreamRequest,
    counts: &Counts,
    state: &mut CallState,
) -> bool {
    if !req.entry.model.local || state.reopened || counts.deltas.load(Ordering::SeqCst) > 0 {
        return false;
    }
    let wanted = match ended {
        // A prompt too large fails the same way uncapped: it is refitted by the caller.
        Ended::Done(Err(error)) => error.is_context_overflow() && !error.is_prompt_too_large(),
        // Only a cut the reservation made: the program's own cap ending a reply is its own.
        Ended::Done(Ok(sent)) => {
            state.cut
                && sent.completion.text.is_empty()
                && sent.completion.finish_reason.as_deref() == Some("length")
        }
        _ => false,
    };
    if wanted {
        state.reopened = true;
        state.uncapped = true;
    }
    wanted
}

/// The last item of a call whose reply came back: its text (when the client gave it whole),
/// its extras and its usage, charged.
fn settle_reply(
    sent: SeamCompletion,
    mut charged: Charge,
    req: &StreamRequest,
    counts: &Counts,
    tx: &mpsc::UnboundedSender<StreamItem>,
    state: &CallState,
) -> StreamItem {
    let labels = req.labels;
    {
        let mut extras = req.extras.lock().unwrap_or_else(PoisonError::into_inner);
        extras.tokens = sent.logprobs;
        extras.enforced = sent.enforced;
        extras.tool_calls.clone_from(&sent.completion.tool_calls);
        extras.prompt = (sent.completion.usage)
            .filter(|_| state.messages.is_none())
            .map(|usage| usage.prompt_tokens);
    }
    let completion = sent.completion;
    // A client that does not stream gives the whole reply at the end. So does an attempt made
    // again for its tool call that made none: its text is the answer.
    let unread = !counts.delivered() || (state.muted && completion.tool_calls.is_empty());
    if unread && !completion.text.is_empty() {
        if counts.take(&completion.text) {
            let _ = tx.send(StreamItem::Delta(Labelled::new(
                completion.text.clone(),
                labels,
            )));
        } else {
            let usage = charged.estimate();
            charged.charge(&usage);
            return over_bound(usage);
        }
    }
    let usage = match completion.usage {
        Some(u) => charged.reported_usage(u),
        None => charged.estimate(),
    };
    charged.charge(&usage);
    if let Some(context) = &req.context {
        (req.entry.calls.emit)(context.event(
            &req.entry.model,
            completion.usage,
            charged.reserved_output,
            &req.messages,
        ));
    }
    let finish = if !completion.tool_calls.is_empty() {
        Finish::ToolCalls
    } else if completion.finish_reason.as_deref() == Some("length") {
        if req.entry.model.local && state.cut_here(req) {
            // The program set no cap: the lease's reservation ended the reply, which is the
            // local runtime's limit, not the model's own stop.
            let calls = &req.entry.calls;
            (calls.emit)(SessionEvent::Notice {
                message: format!(
                    "the reply of the local model {} was cut where the room reserved for it ended; ask for a longer reply with `max_tokens` to take more",
                    req.entry.name
                ),
            });
        }
        Finish::MaxTokens
    } else {
        Finish::Done
    };
    StreamItem::End(StreamEnd { usage, finish })
}

/// The stream's last item for how the call ended, charging its usage.
fn settle(
    ended: Attempted,
    mut charged: Charge,
    req: &StreamRequest,
    counts: &Counts,
    tx: &mpsc::UnboundedSender<StreamItem>,
    state: &CallState,
) -> StreamItem {
    // A reply that passed a bound fails whichever way the request's future ended.
    let ended = match ended {
        Ended::Done(_) if counts.over.load(Ordering::SeqCst) => Ended::Over,
        ended => ended,
    };
    match ended {
        Ended::Done(Ok(sent)) => settle_reply(sent, charged, req, counts, tx, state),
        Ended::Done(Err(e)) => {
            let usage = charged.estimate();
            charged.charge_quietly(&usage);
            let error = if e.is_usage_limit() {
                HostError::RateLimited {
                    message: e.to_string(),
                }
            } else {
                HostError::ModelFailed {
                    message: Labelled::plain(e.to_string()),
                }
            };
            StreamItem::Failed(error, Some(usage))
        }
        // Sent again with thinking off, it thought past its allowance once more.
        Ended::Thought => {
            let message = counts.thinking().failure(&req.entry.name);
            let usage = charged.estimate();
            charged.charge(&usage);
            StreamItem::Failed(
                HostError::ModelFailed {
                    message: Labelled::plain(message),
                },
                Some(usage),
            )
        }
        // Nothing was sent, so nothing is spent.
        Ended::Closed(error) => {
            let usage = Usage::default();
            charged.charge_quietly(&usage);
            StreamItem::Failed(
                HostError::ModelFailed {
                    message: Labelled::plain(error.to_string()),
                },
                Some(usage),
            )
        }
        // The watch's Stop: the program reads the signal and the usage, not the text.
        Ended::Looped(reported) => {
            let usage = match reported {
                Some(reported) => charged.reported_usage(reported),
                None => charged.estimate(),
            };
            charged.charge(&usage);
            StreamItem::End(StreamEnd {
                usage,
                finish: Finish::Done,
            })
        }
        Ended::Over => {
            let usage = charged.estimate();
            charged.charge(&usage);
            over_bound(usage)
        }
        Ended::Cancelled => {
            let usage = charged.estimate();
            charged.charge(&usage);
            StreamItem::End(StreamEnd {
                usage,
                finish: Finish::Cancelled,
            })
        }
        Ended::Deadline => {
            let usage = charged.estimate();
            charged.charge(&usage);
            StreamItem::Failed(
                HostError::Timeout {
                    message: "the model call passed its deadline".to_owned(),
                },
                Some(usage),
            )
        }
    }
}

fn over_bound(usage: Usage) -> StreamItem {
    StreamItem::Failed(
        HostError::ModelFailed {
            message: Labelled::plain(format!(
                "the model's reply passed {MAX_STREAM_DELTAS} deltas or {MAX_STREAM_BYTES} bytes"
            )),
        },
        Some(usage),
    )
}
