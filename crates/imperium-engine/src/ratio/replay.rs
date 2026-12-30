//! Replaying a harness's turn from its tape (RatioHost stage 5): [`Replayer`] stands between the
//! evaluation and Ratio's [`TapeHost`], and [`replay_turn`] runs a recorded turn again with no
//! session behind it.
//!
//! Ratio's tape host answers every input-bearing effect from the tape. The replayer adds what
//! Imperium reports and what Ratio leaves to its host:
//!
//! - **What diverged.** In lenient mode an effect whose request differs from the tape's (or whose
//!   answer the tape holds only as a digest) is a live call; its key is listed. A strict replay
//!   lists the key it stopped at.
//! - **A conversation to go on with.** A live `model.chat` sends the host's conversation, so a
//!   lenient replay writes what the tape answered (messages, replies, tool results) to it too.
//! - **Whether a conversation is still the tape's.** The digest of a `model.chat` request names
//!   its conversation by number only, so the tape would answer whatever the conversation holds.
//!   A lenient replay notes each conversation that got something else than on the tape, and
//!   makes every later `model.chat` on it, or on a copy of it, a live call.
//! - **Recorded subagents first** (`--subagent-replay`): a call that only starts or awaits
//!   subagents goes past the tape to the engine, where the recordings answer it.

use super::resume;
use super::turn::{EntryInput, Reply, TurnInput, TurnOutcome, run_taped};
use super::*;

use ::ratio::frame::{Amounts, Caps, Card, Prices, Structured};
use ::ratio::interp::EffectRequest;
use ::ratio::tape::{
    CacheDecision, Decision, Event, FitRec, RecordMode, RecordOptions, ReplayOptions, Resolver,
    ResumeOptions, SelectRec, Tape, TapeHost, TapeSink,
};
use ::ratio::{CancelToken, Limits, Outcome};
use serde::{Deserialize, Serialize};

/// The tools whose calls the recordings of a run's subagents answer whole.
const SUBAGENT_TOOLS: &[&str] = &["spawn_agent", "await_tasks", "delegate_chunks"];

/// What a turn did with its tape.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TapeReport {
    /// `record`, `full`, `replay` or `lenient`.
    pub mode: &'static str,
    /// The effects the tape holds.
    pub entries: u64,
    /// The effects answered from the tape.
    pub replayed: u64,
    /// The keys of the effects the tape did not answer: a lenient replay's live calls, or where a
    /// strict replay stopped.
    pub diverged: Vec<String>,
    /// The bodies the tape names by their digest only, because they are labelled secret.
    pub redacted: u64,
}

/// The entries of `tape` and the bodies it names by a redaction digest only.
fn counted(tape: &str) -> (u64, u64) {
    tape.lines().fold((0, 0), |(entries, redacted), line| {
        (
            entries + u64::from(line.starts_with("{\"e\":")),
            redacted + u64::from(line.starts_with("{\"blob\":\"r:")),
        )
    })
}

/// [`super::run_entry`] whose tape lines go to `sink` as they are made, so that the run can be
/// gone on with elsewhere. `key` keys the digests of labelled values.
///
/// # Errors
///
/// As [`super::run_entry`], and a tape that cannot be recorded.
pub async fn run_entry_durable(
    host: &Arc<RatioHost>,
    program: &Program,
    input: &EntryInput,
    limits: Limits,
    cancel: CancelToken,
    key: [u8; 32],
    sink: Arc<dyn TapeSink>,
) -> Result<TurnOutcome, String> {
    let taped = Taped::durable(host, key, sink)?;
    run_taped(host, program, input, limits, cancel, None, Some(taped)).await
}

/// Goes on with a run that was cut off, from the tape [`run_entry_durable`] wrote: what the tape
/// answers is not asked again, open tool calls are answered as interrupted, and the lines of what
/// follows go to `sink`. `since_start` is the time since the run first started.
///
/// # Errors
///
/// As [`run_entry_durable`], and a tape Ratio refuses, or a host with secrecy labels on.
///
/// A tool dispatch open at the cut is answered as failed, call by call; a daemon's own resume
/// raises it instead.
#[allow(clippy::too_many_arguments)]
pub async fn run_entry_resumed(
    host: &Arc<RatioHost>,
    program: &Program,
    input: &EntryInput,
    limits: Limits,
    cancel: CancelToken,
    key: [u8; 32],
    recorded: &str,
    since_start: std::time::Duration,
    sink: Arc<dyn TapeSink>,
) -> Result<TurnOutcome, String> {
    let onward = Arc::new(resume::Onward(Arc::clone(host)));
    let taped = Taped::going_on(host, recorded, key, since_start, sink, onward)?;
    run_taped(host, program, input, limits, cancel, None, Some(taped)).await
}

/// A turn's tape: being written, or answering.
pub(super) enum Taped {
    Record(Arc<TapeHost>, &'static str),
    Replay(Arc<Replayer>),
    /// A turn a restart cut off: the tape answers up to the cut (writing what it answered to
    /// the host's conversations), and the turn goes on live.
    Resumed(Arc<Replayer>),
    /// A workflow run continued from its journal, which goes on recording it.
    Continued(Arc<Replayer>),
}

impl Taped {
    /// The tape a turn on `host` runs with.
    ///
    /// # Errors
    ///
    /// A key that keys nothing, or a tape Ratio refuses.
    pub(super) fn new(host: &Arc<RatioHost>, mode: &TapeMode) -> Result<Taped, String> {
        let (key, full) = match mode {
            TapeMode::Record { key } => (key, false),
            TapeMode::RecordFull { key } => (key, true),
            TapeMode::Journal {
                key,
                journal,
                guard,
            } => {
                let inner: Arc<dyn Host> = Arc::clone(host) as Arc<dyn Host>;
                let tape = super::journal::tape_host(
                    inner,
                    *key,
                    journal,
                    Arc::clone(guard),
                    host.secrecy.is_some(),
                )?;
                return Ok(match journal.resume_after {
                    Some(_) => Taped::Continued(Replayer::continued(host, tape)),
                    None => Taped::Record(Arc::new(tape), "record"),
                });
            }
            TapeMode::Replay { tape, key } => {
                return Replayer::new(host, tape, *key, false, None).map(Taped::Replay);
            }
            TapeMode::Lenient { tape, key } => {
                return Replayer::new(host, tape, *key, true, None).map(Taped::Replay);
            }
        };
        let options = RecordOptions::new(*key)
            .map_err(|e| format!("the tape cannot be recorded: {}", e.0))?
            .headless(true)
            .mode(if full {
                RecordMode::Full
            } else {
                RecordMode::Default
            });
        let inner: Arc<dyn Host> = Arc::clone(host) as Arc<dyn Host>;
        Ok(Taped::Record(
            Arc::new(TapeHost::record(inner, options)),
            if full { "full" } else { "record" },
        ))
    }

    /// A recording whose lines also go to `sink` as they are made, for a resume.
    pub(super) fn durable(
        host: &Arc<RatioHost>,
        key: [u8; 32],
        sink: Arc<dyn TapeSink>,
    ) -> Result<Taped, String> {
        let options = RecordOptions::new(key)
            .map_err(|e| format!("the tape cannot be recorded: {}", e.0))?
            .headless(host.secrecy.is_some());
        let inner: Arc<dyn Host> = Arc::clone(host) as Arc<dyn Host>;
        Ok(Taped::Record(
            Arc::new(TapeHost::record_to(inner, options, sink)),
            "record",
        ))
    }

    /// The tape a claimed, interrupted turn goes on with.
    ///
    /// # Errors
    ///
    /// A tape Ratio refuses, or a turn whose time ran out.
    pub(super) fn resume(
        live: &Arc<RatioHost>,
        claimed: &resume::Claimed,
        key: [u8; 32],
    ) -> Result<Taped, String> {
        Taped::going_on(
            live,
            &claimed.tape,
            key,
            claimed.header.since_start(),
            Arc::new(resume::Discard),
            Arc::new(resume::Interrupted),
        )
    }

    /// The tape `recorded` going on, its new lines to `sink`.
    fn going_on(
        live: &Arc<RatioHost>,
        recorded: &str,
        key: [u8; 32],
        since_start: std::time::Duration,
        sink: Arc<dyn TapeSink>,
        resolver: Arc<dyn Resolver>,
    ) -> Result<Taped, String> {
        // A tape from before the setting was turned on would be continued in clear.
        if live.secrecy.is_some() {
            return Err(super::journal::UNRESUMABLE_SECRETS.to_owned());
        }
        let options = ResumeOptions {
            redaction_key: key,
            mode: RecordMode::Default,
            since_start,
            limit: None,
            permute: None,
        };
        let inner: Arc<dyn Host> = Arc::clone(live) as Arc<dyn Host>;
        let tape = TapeHost::resume(inner, recorded, options, sink, resolver)
            .map_err(|e| e.to_string())?;
        live.watch_asked();
        let (entries, redacted) = counted(recorded);
        Ok(Taped::Resumed(Arc::new(Replayer {
            durable: false,
            interrupted: tape.open_calls(),
            tape: Arc::new(tape),
            live: Arc::clone(live),
            lenient: true,
            entries,
            redacted,
            seen: Mutex::default(),
            cards: None,
        })))
    }

    pub(super) fn host(&self) -> Arc<dyn Host> {
        match self {
            Taped::Record(tape, _) => Arc::clone(tape) as Arc<dyn Host>,
            Taped::Replay(replayer) | Taped::Resumed(replayer) | Taped::Continued(replayer) => {
                Arc::clone(replayer) as Arc<dyn Host>
            }
        }
    }

    pub(super) fn tape(&self) -> Arc<dyn Tape> {
        match self {
            Taped::Record(tape, _) => Arc::clone(tape) as Arc<dyn Tape>,
            Taped::Replay(replayer) => Arc::clone(replayer) as Arc<dyn Tape>,
            // Ratio's own tape carries the resume; the wrapper only follows its answers.
            Taped::Resumed(replayer) | Taped::Continued(replayer) => {
                Arc::clone(&replayer.tape) as Arc<dyn Tape>
            }
        }
    }

    /// The tape written (a recording's only), and what the turn did with it.
    pub(super) fn finish(&self) -> (Option<String>, TapeReport) {
        match self {
            Taped::Record(tape, mode) => recorded(tape, mode),
            Taped::Continued(replayer) => recorded(&replayer.tape, "record"),
            Taped::Replay(replayer) | Taped::Resumed(replayer) => (None, replayer.report()),
        }
    }
}

/// What a replay did so far.
#[derive(Default)]
struct Seen {
    replayed: u64,
    diverged: Vec<String>,
    /// The tape refused to go on: the key it stopped at is listed.
    stopped: bool,
}

/// The host and tape of a replayed turn: see the module documentation.
pub(super) struct Replayer {
    /// The tape is a journal on disk: every live call goes through it, so that the run can be
    /// continued again.
    durable: bool,
    tape: Arc<TapeHost>,
    live: Arc<RatioHost>,
    lenient: bool,
    entries: u64,
    redacted: u64,
    seen: Mutex<Seen>,
    /// For a replay with no session behind it: the models the recording resolved, by the name the
    /// program used.
    cards: Option<BTreeMap<String, ModelCard>>,
    /// The calls open where a resumed turn was cut: none of their approvals is asked again.
    interrupted: Vec<String>,
}

impl Replayer {
    /// A journal's tape going on: what it answers is applied to the conversations of `live`
    /// too, which a live call reads and which are otherwise empty in a fresh turn.
    fn continued(live: &Arc<RatioHost>, tape: TapeHost) -> Arc<Replayer> {
        live.watch_asked();
        Arc::new(Replayer {
            durable: true,
            tape: Arc::new(tape),
            live: Arc::clone(live),
            lenient: true,
            entries: 0,
            redacted: 0,
            seen: Mutex::default(),
            cards: None,
            interrupted: Vec::new(),
        })
    }

    fn new(
        live: &Arc<RatioHost>,
        tape: &str,
        key: [u8; 32],
        lenient: bool,
        cards: Option<BTreeMap<String, ModelCard>>,
    ) -> Result<Arc<Replayer>, String> {
        if super::journal::lacks_images(tape) {
            return Err(format!(
                "replay diverged: {}",
                super::journal::IMAGE_NOT_STORED
            ));
        }
        let options = ReplayOptions {
            redaction_key: Some(key),
            lenient,
            ..ReplayOptions::default()
        };
        let inner: Arc<dyn Host> = Arc::clone(live) as Arc<dyn Host>;
        let host = TapeHost::replay(inner, tape, options)
            .map_err(|e| format!("the tape was refused: {}", e.0))?;
        live.watch_asked();
        let (entries, redacted) = counted(tape);
        Ok(Arc::new(Replayer {
            tape: Arc::new(host),
            live: Arc::clone(live),
            lenient,
            entries,
            redacted,
            seen: Mutex::default(),
            cards,
            durable: false,
            interrupted: Vec::new(),
        }))
    }

    fn report(&self) -> TapeReport {
        let seen = lock(&self.seen);
        TapeReport {
            mode: if self.lenient { "lenient" } else { "replay" },
            entries: self.entries,
            replayed: seen.replayed,
            diverged: seen.diverged.clone(),
            redacted: self.redacted,
        }
    }

    /// Whether the host's conversations follow the tape's: a live call may read them.
    fn follows(&self) -> bool {
        self.lenient || self.live.recorded_subagents
    }

    /// Notes how the effect `key` was answered; whether it was a live call.
    fn note(&self, key: &str) -> bool {
        let live = self.live.was_asked(key);
        let refused = !live && self.tape.divergence().is_some();
        let mut seen = lock(&self.seen);
        if live || (refused && !seen.stopped) {
            seen.diverged.push(key.to_owned());
        }
        seen.stopped |= refused;
        if !live && !refused {
            seen.replayed += 1;
        }
        live
    }

    /// Notes that `conv` no longer holds what it held on the tape: see the module documentation.
    fn depart(&self, conv: Option<i64>) {
        if let Some(conv) = conv {
            self.live.convs.depart(conv);
        }
    }
}

/// A recording's tape and report.
fn recorded(tape: &TapeHost, mode: &'static str) -> (Option<String>, TapeReport) {
    let text = tape.tape();
    let (entries, redacted) = counted(&text);
    let report = TapeReport {
        mode,
        entries,
        redacted,
        ..TapeReport::default()
    };
    (Some(text), report)
}

/// The operations that make a conversation and answer its handle.
const MAKES_CONVERSATION: &[&str] = &["context.new", "context.fork", "context.fork_at"];

/// The operation that takes what waits for a conversation into it: the request is always the
/// same, and only the answer says what was taken.
const SAFE_POINT: &str = "context.safe_point";

/// Whether the conversation operation `builtin` did to the host's conversation (`own`) what it did
/// to the recorded one (`taped`).
fn did_the_same(
    builtin: &str,
    taped: &Result<Value, HostError>,
    own: &Result<Value, HostError>,
) -> bool {
    match (taped, own) {
        (Ok(taped), Ok(own)) => {
            builtin != SAFE_POINT
                || ::ratio::tape::value_digest(taped) == ::ratio::tape::value_digest(own)
        }
        (Err(_), Err(_)) => true,
        _ => false,
    }
}

/// Whether `call` only starts or awaits subagents, so a run's recordings answer all of it. A
/// dispatch that also holds any other call stays on the tape: nothing else runs live.
fn only_subagents(call: &ToolInvocation) -> bool {
    let recorded = |tool: &str| SUBAGENT_TOOLS.contains(&tool);
    if !is_dispatch(&call.builtin) {
        return recorded(&call.tool);
    }
    call.tool_calls()
        .is_ok_and(|calls| !calls.is_empty() && calls.iter().all(|c| recorded(&c.name)))
}

fn is_dispatch(builtin: &str) -> bool {
    matches!(builtin, "tools.dispatch" | "tools.dispatch_all")
}

impl Host for Replayer {
    fn generate(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        req: ModelRequest,
    ) -> HostFuture<Result<ModelResponse, HostError>> {
        let key = cx.key.to_string();
        let answer = Host::generate(Arc::clone(&self.tape), frame, cx, req);
        self.note(&key);
        answer
    }

    fn stream(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        req: ModelRequest,
    ) -> Box<dyn ModelStream> {
        let key = cx.key.to_string();
        let answer = Host::stream(Arc::clone(&self.tape), frame, cx, req);
        self.note(&key);
        answer
    }

    fn embed(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        texts: Vec<Labelled<String>>,
        model: Option<ModelRef>,
    ) -> HostFuture<Result<Vec<Vec<f32>>, HostError>> {
        let key = cx.key.to_string();
        let answer = Host::embed(Arc::clone(&self.tape), frame, cx, texts, model);
        self.note(&key);
        answer
    }

    fn count_tokens(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: Option<EffectCtx>,
        model: ModelRef,
        what: Countable,
    ) -> HostFuture<Result<TokenCount, HostError>> {
        let key = cx.as_ref().map(|cx| cx.key.to_string());
        let answer = Host::count_tokens(Arc::clone(&self.tape), frame, cx, model, what);
        if let Some(key) = key {
            self.note(&key);
        }
        answer
    }

    fn resolve_model(&self, frame: &FrameCtx, model: &ModelRef) -> Result<ModelCard, HostError> {
        match &self.cards {
            Some(cards) => cards
                .get(&*model.0)
                .cloned()
                .ok_or_else(|| HostError::NotFound {
                    message: format!("the recording resolved no model `{}`", model.0),
                }),
            None => self.tape.resolve_model(frame, model),
        }
    }

    fn call_tool(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        call: ToolInvocation,
    ) -> HostFuture<Result<ToolOutcome, HostError>> {
        let conv = is_dispatch(&call.builtin)
            .then(|| call.arg("conv").and_then(Value::as_int))
            .flatten();
        if self.live.recorded_subagents && only_subagents(&call) {
            // Nothing says whether the recordings are the reports the tape's turn had.
            self.depart(conv);
            return Host::call_tool(Arc::clone(&self.live), frame, cx, call);
        }
        let key = cx.key.to_string();
        let owner = conv.map(|conv| self.live.owner_of(&frame, conv));
        let answer = Host::call_tool(Arc::clone(&self.tape), frame, cx, call);
        if self.note(&key) {
            self.depart(conv);
            return answer;
        }
        let (true, Some(conv), Some(owner)) = (self.follows(), conv, owner) else {
            return answer;
        };
        let live = Arc::clone(&self.live);
        Box::pin(async move {
            let outcome = answer.await?;
            live.take_results(&owner, conv, &outcome.value)?;
            Ok(outcome)
        })
    }

    fn tool_class(&self, frame: &FrameCtx, tool: &str) -> ToolClass {
        self.tape.tool_class(frame, tool)
    }

    fn offers_ratio_tools(&self) -> bool {
        self.tape.offers_ratio_tools()
    }

    fn offers_scoped_context(&self) -> bool {
        self.tape.offers_scoped_context()
    }

    fn offers_typed_agent_reports(&self) -> bool {
        self.tape.offers_typed_agent_reports()
    }

    fn is_secret_path(&self, frame: &FrameCtx, path: &str) -> bool {
        self.tape.is_secret_path(frame, path)
    }

    fn source_labels(&self, frame: &FrameCtx, builtin: &str, args: &[(Arc<str>, Value)]) -> Labels {
        self.tape.source_labels(frame, builtin, args)
    }

    fn conversation(&self, frame: &FrameCtx, which: ConvSelector) -> Result<ConvId, HostError> {
        self.tape.conversation(frame, which)
    }

    fn conversation_digest(&self, frame: &FrameCtx, conv: ConvId) -> Result<Digest, HostError> {
        self.tape.conversation_digest(frame, conv)
    }

    fn conversation_labels(&self, frame: &FrameCtx, conv: ConvId) -> Result<Labels, HostError> {
        self.tape.conversation_labels(frame, conv)
    }

    fn chat(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        conv: ConvId,
        req: RatioChatRequest,
    ) -> HostFuture<Result<ModelResponse, HostError>> {
        let key = cx.key.to_string();
        let id = conv.0 as i64;
        if self.lenient && !self.durable && self.live.convs.departed(id) {
            let answer = Host::chat(Arc::clone(&self.live), frame, cx, conv, req);
            self.note(&key);
            return answer;
        }
        let owner = self.live.owner_of(&frame, id);
        let answer = Host::chat(Arc::clone(&self.tape), frame, cx, conv, req);
        if self.note(&key) {
            self.depart(Some(id));
            return answer;
        }
        if !self.follows() {
            return answer;
        }
        let live = Arc::clone(&self.live);
        Box::pin(async move {
            let reply = answer.await?;
            live.take_reply(&owner, id, &reply)?;
            Ok(reply)
        })
    }

    fn open_frame(&self, parent: &FrameCtx, child: &FrameCtx) -> Result<(), HostError> {
        self.tape.open_frame(parent, child)
    }

    fn close_frame(&self, frame: &FrameCtx, outcome: FrameOutcome) {
        self.tape.close_frame(frame, outcome);
    }

    fn operate(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        op: Operation,
    ) -> HostFuture<Result<Value, HostError>> {
        // A person's answer is never the tape's: every replay asks for it live.
        if &*op.builtin == ASK {
            return Host::operate(Arc::clone(&self.tape), frame, cx, op);
        }
        let key = cx.key.to_string();
        let on_conversation = op.builtin.starts_with("context.") || &*op.builtin == "tools.refuse";
        let builtin = Arc::clone(&op.builtin);
        let conv = op
            .args
            .iter()
            .find(|(name, _)| on_conversation && &**name == "conv")
            .and_then(|(_, conv)| conv.as_int());
        let again = (self.follows() && on_conversation).then(|| (frame.clone(), op.clone()));
        let answer = Host::operate(Arc::clone(&self.tape), frame, cx, op);
        if self.note(&key) {
            if !MAKES_CONVERSATION.contains(&&*builtin) {
                self.depart(conv);
                return answer;
            }
            // Another request made it, so it is not the one the tape's turn went on with.
            return Box::pin(async move {
                let made = answer.await?;
                self.depart(made.as_int());
                Ok(made)
            });
        }
        let Some((frame, op)) = again else {
            return answer;
        };
        let own = ops::refuse_secret(&op).and_then(|()| self.live.answer(&frame, &op));
        if !self.lenient {
            return answer;
        }
        // The conversation a live call changed answers for itself.
        Box::pin(async move {
            let taped = answer.await;
            if !did_the_same(&builtin, &taped, &own) {
                self.depart(conv);
            }
            own
        })
    }

    fn approve(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        req: ApprovalRequest,
    ) -> HostFuture<Result<bool, HostError>> {
        if self.interrupted.contains(&cx.key.to_string()) {
            return Box::pin(async { Err(resume::interrupted()) });
        }
        Host::approve(Arc::clone(&self.tape), frame, cx, req)
    }

    fn now(&self) -> Instant {
        self.tape.now()
    }

    fn wall_clock(&self) -> WallClock {
        self.tape.wall_clock()
    }

    fn seed(&self) -> [u8; 32] {
        self.tape.seed()
    }

    fn timer(&self, at: Instant) -> HostFuture<()> {
        self.tape.timer(at)
    }

    fn emit(&self, frame: &FrameCtx, event: RatioEvent) -> Result<(), HostError> {
        self.tape.emit(frame, event)
    }
}

/// Every [`Tape`] method the replayer passes on as it is. The trait's provided methods are listed
/// too: one left out would answer its default instead of the tape's.
macro_rules! forward_to_tape {
    ($(fn $name:ident($($arg:ident: $ty:ty),*) $(-> $ret:ty)?;)*) => {
        $(fn $name(&self, $($arg: $ty),*) $(-> $ret)? {
            Tape::$name(&*self.tape, $($arg),*)
        })*
    };
}

impl Tape for Replayer {
    forward_to_tape! {
        fn replaying() -> bool;
        fn turn_start(seed: [u8; 32], root: &FrameCtx);
        fn program(program: &Arc<Prepared>);
        fn record(ev: Event);
        fn output(ev: &RatioEvent);
        fn answered(req: &EffectRequest, result: &Result<Value, HostError>) -> Result<(), String>;
        fn admission_named(key: &str) -> Option<Decision>;
        fn admitted_in(key: &str) -> Option<String>;
        fn held_named(key: &str) -> Option<Amounts>;
        fn completed_named(key: &str) -> Option<Amounts>;
        fn frame_room(path: &str) -> Option<Caps>;
        fn cancel_point(branch: &str) -> Option<(u64, u64)>;
        fn timeout_point(branch: &str, scope: u32) -> Option<(u64, u64)>;
        fn skipped(construct: &str, index: u32) -> bool;
        fn winner(construct: &str) -> Option<u32>;
        fn first_failure(construct: &str) -> Option<u32>;
        fn check_ended(key: &::ratio::host::EffectKey) -> Result<(), String>;
        fn divergence() -> Option<String>;
        fn check_stream_usage(key: &str, charged: ::ratio::host::Usage) -> Result<(), String>;
        fn value_digest(v: &Value) -> String;
        fn name(text: &str, labelled: bool) -> String;
        fn cache_decision(at: &str) -> Option<CacheDecision>;
        fn cache_outcome(at: &str) -> Option<String>;
        fn cache_promotion(from: &str) -> Option<String>;
        fn cache_value(at: &str, text: &str, labels: Labels);
        fn cached_value(at: &str) -> Option<Result<(String, Labels), String>>;
        fn fold_order(construct: &str) -> Vec<u32>;
        fn clock(key: &str) -> Option<(i64, i32)>;
        fn reading(key: &str) -> Option<Caps>;
        fn fit(key: &str) -> Option<FitRec>;
        fn select(key: &str) -> Option<SelectRec>;
        fn state_read(package: &str) -> Option<String>;
        fn cap(node: &str) -> Option<(String, Caps)>;
        fn cap_refused(key: &str) -> bool;
        fn check_rated_model(key: &str, model: &str) -> Result<(), String>;
        fn admitted_card(key: &str) -> Option<Card>;
        fn note_divergence(message: &str);
    }

    /// A lenient replay caps no branch at its recorded steps: a live reply takes its own.
    fn step_total(&self, branch: &str) -> Option<u64> {
        if self.lenient {
            return None;
        }
        self.tape.step_total(branch)
    }

    fn check_steps(&self, branch: &str, steps: u64) -> Result<(), String> {
        if self.went_live() {
            return Ok(());
        }
        self.tape.check_steps(branch, steps)
    }

    /// The reply of a lenient replay that made a live call is that run's own: only a divergence
    /// that stopped the replay fails it.
    fn turn_end(&self, outcome: &Outcome, program: &Prepared) -> Result<(), String> {
        if self.went_live() {
            return self.divergence().map_or(Ok(()), Err);
        }
        self.tape.turn_end(outcome, program)
    }
}

impl Replayer {
    /// Whether a lenient replay has made a live call.
    fn went_live(&self) -> bool {
        self.lenient && !lock(&self.seen).diverged.is_empty()
    }
}

/// The built-in a person answers, which Ratio never takes from a tape.
const ASK: &str = "session.ask";

impl RatioHost {
    /// Starts noting the input-bearing effects this host is asked for (a replay asks only for
    /// what its tape does not answer).
    fn watch_asked(&self) {
        *lock(&self.asked) = Some(std::collections::BTreeSet::new());
    }

    /// Notes an effect asked of this host, while a replay watches.
    pub(super) fn ask(&self, cx: &EffectCtx) {
        if let Some(asked) = lock(&self.asked).as_mut() {
            asked.insert(cx.key.to_string());
        }
    }

    fn was_asked(&self, key: &str) -> bool {
        lock(&self.asked)
            .as_ref()
            .is_some_and(|asked| asked.contains(key))
    }

    /// A taped reply joins its conversation, its calls pending, as a live one does.
    fn take_reply(&self, owner: &str, conv: i64, reply: &ModelResponse) -> Result<(), HostError> {
        let calls = reply
            .tool_calls
            .iter()
            .map(|c| ConvCall {
                id: c.id.to_string(),
                name: c.name.to_string(),
                arguments: c.arguments.value.clone(),
            })
            .collect();
        self.convs.append_reply(
            owner,
            conv,
            reply.text.value.clone(),
            calls,
            reply.text.labels,
        )?;
        self.note_labelled(conv);
        Ok(())
    }

    /// The results of a taped dispatch (`{ tool_results: [{ call_id, text, … }] }`) join their
    /// conversation, each answering its call.
    fn take_results(&self, owner: &str, conv: i64, value: &Value) -> Result<(), HostError> {
        let results = value
            .field("tool_results")
            .and_then(|l| l.elements())
            .unwrap_or_default();
        for result in results {
            let id = result.field("call_id").unwrap_or_default();
            let text = result.field("text").unwrap_or_default();
            self.convs.answer_call(
                owner,
                conv,
                id.as_text().unwrap_or_default(),
                text.as_text().unwrap_or_default().to_owned(),
                text.scan(),
            )?;
        }
        self.note_labelled(conv);
        Ok(())
    }
}

/// What a recorded turn was run with, kept beside its tape so that it can be replayed with no
/// session: the message, the authority and the models the program's names resolved to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnSetup {
    pub message: String,
    pub index: i64,
    /// Whether the package's source may replace the main system prompt.
    pub may_replace: bool,
    /// The permission mode's name.
    pub mode: String,
    /// The tools the agent had; `None` when nothing could run one.
    pub tools: Option<Vec<String>>,
    pub changes: bool,
    pub attended: bool,
    pub cost_cap: Option<u64>,
    pub token_cap: Option<u64>,
    pub models: Vec<SetupModel>,
    pub steps: u64,
    pub heap: u64,
    pub call_depth: u32,
}

/// One name a program could use for a model, and the card it resolved to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SetupModel {
    /// The name the program uses (an alias, or the model's own).
    pub alias: String,
    pub name: String,
    pub location: String,
    pub max_output: Option<u64>,
    pub window: Option<u64>,
    /// Micro-units of money per million tokens: input, output.
    pub prices: Option<(u64, u64)>,
    pub local: bool,
    pub structured: String,
    pub logprobs: bool,
}

const LOCAL: &str = "local";
const CLOUD: &str = "cloud";

impl SetupModel {
    fn of(alias: &str, entry: &ModelEntry) -> SetupModel {
        SetupModel {
            alias: alias.to_owned(),
            name: entry.name.clone(),
            location: if entry.location == Location::Local {
                LOCAL
            } else {
                CLOUD
            }
            .to_owned(),
            max_output: entry.card.max_output,
            window: entry.card.window,
            prices: entry.card.prices.map(|p| (p.input, p.output)),
            local: entry.card.local,
            structured: entry.card.structured.name().to_owned(),
            logprobs: entry.card.logprobs,
        }
    }

    fn card(&self) -> ModelCard {
        ModelCard {
            name: Arc::from(self.name.as_str()),
            // An unknown word is a hosted model: the stricter reading for a secret.
            location: if self.location == LOCAL {
                Location::Local
            } else {
                Location::Cloud
            },
            card: Card {
                max_output: self.max_output,
                window: self.window,
                prices: self.prices.map(|(input, output)| Prices { input, output }),
                local: self.local,
                structured: Structured::named(&self.structured).unwrap_or_default(),
                logprobs: self.logprobs,
                thinking_cap: false,
                reasoning_stream: false,
            },
        }
    }

    /// Every name a turn's program could use: the models' own and their aliases.
    pub(super) fn all(models: &[ModelEntry], aliases: &BTreeMap<String, String>) -> Vec<Self> {
        let own = models.iter().map(|m| SetupModel::of(&m.name, m));
        let aliased = aliases.iter().filter_map(|(alias, name)| {
            let model = models.iter().find(|m| m.name == *name)?;
            Some(SetupModel::of(alias, model))
        });
        own.chain(aliased).collect()
    }
}

/// How a recorded turn went when it was run again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayedTurn {
    /// The reply, or the raised error's kind and message (`Replay` for a divergence).
    pub reply: Result<Reply, (String, String)>,
    pub report: TapeReport,
    /// The turn's scheduling events as the tape holds them, one line each: keys and amounts,
    /// never a value.
    pub events: Vec<String>,
}

/// Runs `program` again on `tape` with what `setup` says the turn was run with: every effect is
/// answered from the tape and checked against it. No model, tool, approval or conversation of a
/// session is behind it, so nothing live happens whatever the tape says.
///
/// # Errors
///
/// A setup that does not read, a tape Ratio refuses, or a turn that cannot start.
pub async fn replay_turn(
    program: &Program,
    setup: &TurnSetup,
    tape: &str,
    keys: &Keys,
    cancel: CancelToken,
) -> Result<ReplayedTurn, String> {
    let mode = setup
        .mode
        .parse::<imperium_api::PermissionMode>()
        .map_err(|error| error.to_string())?;
    let scope = authority(
        setup
            .tools
            .as_ref()
            .map(|tools| tools.iter().map(String::as_str)),
        setup.changes,
        // Nobody is asked anything by a replay, but the frames open in the recorded scope.
        setup.attended,
        setup.cost_cap,
        setup.token_cap,
    );
    let mut config = HostConfig::new(tokio::runtime::Handle::current(), scope);
    config.entry_package.clone_from(&program.name);
    config.entry_may_replace = setup.may_replace;
    config.mode = Some(Arc::new(move || mode));
    config.redact_key = Some(keys.redact());
    let host = RatioHost::new(config);
    let cards = setup
        .models
        .iter()
        .map(|m| (m.alias.clone(), m.card()))
        .collect();
    let replayer = Replayer::new(&host, tape, keys.tape(), false, Some(cards))?;
    let input = EntryInput::Turn(TurnInput {
        message: setup.message.clone(),
        index: setup.index,
        resumed: false,
    });
    let limits = Limits {
        steps: setup.steps,
        heap: setup.heap,
        call_depth: setup.call_depth,
    }
    .clamped();
    let taped = Taped::Replay(Arc::clone(&replayer));
    let TurnOutcome { reply, .. } =
        run_taped(&host, program, &input, limits, cancel, None, Some(taped)).await?;
    Ok(ReplayedTurn {
        reply,
        report: replayer.report(),
        events: replayer.tape.events(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tapes_entries_and_redacted_bodies_are_counted() {
        let tape = concat!(
            "{\"tape\":10}\n",
            "{\"blob\":\"r:ab\",\"redacted\":true}\n",
            "{\"blob\":\"cd\",\"data\":\"{\\\"e\\\":1}\"}\n",
            "{\"e\":\"turn/e1#0\",\"q\":\"k:ef\",\"b\":\"r:ab\",\"l\":1}\n",
            "{\"end\":\"01\"}\n",
        );
        assert_eq!(counted(tape), (1, 1));
    }

    #[test]
    fn an_operation_did_the_same_when_it_ended_alike_and_took_the_same() {
        let ok = |text: &str| Ok(Value::text(text));
        let failed = || {
            Err(HostError::Invalid {
                message: "no".to_owned(),
            })
        };
        assert!(did_the_same("context.append_turn", &ok("a"), &ok("a")));
        assert!(did_the_same("context.append_turn", &failed(), &failed()));
        assert!(!did_the_same("context.append_turn", &ok("a"), &failed()));
        assert!(!did_the_same("context.append_turn", &failed(), &ok("a")));
        // A position differs only after something else did, which was noted then.
        assert!(did_the_same("context.mark", &ok("a"), &ok("b")));
        assert!(did_the_same(SAFE_POINT, &ok("a"), &ok("a")));
        assert!(!did_the_same(SAFE_POINT, &ok("a"), &ok("b")));
    }

    fn call(builtin: &str, tool: &str, calls: &[&str]) -> ToolInvocation {
        let calls = calls
            .iter()
            .map(|name| {
                Value::record(vec![
                    ("id", Value::text(name)),
                    ("name", Value::text(name)),
                    ("arguments", Value::record(Vec::new()).unwrap()),
                ])
                .unwrap()
            })
            .collect();
        ToolInvocation {
            tool: Arc::from(tool),
            builtin: Arc::from(builtin),
            args: vec![(Arc::from("calls"), Value::list(calls).unwrap())],
            secret: false,
            in_defer: false,
        }
    }

    /// Only a call the recordings answer whole passes the tape: one that would also write a file
    /// stays on it, so a replay never runs a tool.
    #[test]
    fn only_calls_that_are_all_subagents_go_past_the_tape() {
        assert!(only_subagents(&call("tools.call_tool", "spawn_agent", &[])));
        assert!(!only_subagents(&call("tools.call_tool", "write_file", &[])));
        let dispatch = |calls: &[&str]| only_subagents(&call("tools.dispatch_all", "", calls));
        assert!(dispatch(&["spawn_agent", "await_tasks"]));
        assert!(!dispatch(&["spawn_agent", "write_file"]));
        assert!(!dispatch(&[]));
    }
}
