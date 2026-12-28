//! A Ratio profile run by the computer that takes a pool task (`pool.session_start` with
//! `profile`). Only the packages that came with the app run, named by their closure hash and
//! never sent as source: sending source would let one computer run programs on another.
//!
//! The profile gets exactly the session's own tools ([`super::session`]): each call goes through
//! [`session::run_tool`], so the sandbox, the network, the granted secrets and the sender's
//! signed answer to each command are those of the same task without a profile. Its model calls
//! run on this computer's local model. Its tape goes back as `tape` events at each turn boundary
//! (before a model call, before a tool call and at the end), unless the sender asked for none,
//! the task was granted secrets or secrecy labels are on here.

//!
//! A run whose worker was lost goes on at another worker from that tape (feature
//! `pool-ratio-resume`): the start's `transcript` is `{"resume": ...}`, what the tape answers is
//! not asked or run again, a call with an unknown outcome is answered as failed, and the answers
//! this computer had signed are signed again for the new worker. An allow goes along only while
//! the tape is its header alone: past that its call may be issued already, so it is asked again.
//! A tape of another version of Ratio or of the profile is not resumed: the brief is run again.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use imperium_api::ToolSpec;
use imperium_config::Settings;
use imperium_engine::ratio::lang::frame::{Card, Location, Scope, Structured, ToolPat, ToolSet};
use imperium_engine::ratio::lang::tape::{TapeError, TapeSink};
use imperium_engine::ratio::lang::{CancelToken, Limits};
use imperium_engine::ratio::{
    CallOutcome, DispatchCall, DispatchFuture, Dispatched, Dispatcher, EntryInput, HostConfig,
    ModelEntry, RatioHost, SessionFacts, TaskStart, TurnExtras, TurnInput, run_entry,
    run_entry_durable, run_entry_resumed,
};
use imperium_engine::{ModelRuntime, ResolvedModel};
use imperium_models::{
    ChatClient, ChatClients, ChatFuture, ChatRequest, Completion, Endpoint, ModelError, RemoteEvent,
};
use imperium_protocol::methods::{PoolInfer, PoolSessionStart};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::approvals;
use super::infer::Runner;
use super::session::{self, Place, Task};
use super::{Pool, lock};
use crate::DaemonState;
use crate::harnesses::{self, Resolved};

/// Most bytes of a tape that are sent; past it the tape is given up.
const MAX_TAPE: usize = 16 * 1024 * 1024;
/// Most bytes of tape lines in one event, but for a single longer line.
const TAPE_EVENT: usize = 256 * 1024;
/// The key of a resumed run's part of the start's `transcript`.
const GOING: &str = "resume";

/// The name the worker's model has in the profile's host.
const MODEL: &str = "root";
/// The endpoint kind of the client that asks the worker's own model.
const KIND: &str = "profile-worker";

/// The packages that came with this app and can run as a task, as they came: the shipped `user:`
/// ones and the built-in `std:` ones.
fn embedded() -> &'static [Resolved] {
    static EMBEDDED: OnceLock<Vec<Resolved>> = OnceLock::new();
    EMBEDDED.get_or_init(|| {
        // A folder that is never made: no folder of the user's stands in for a package.
        let mut random = [0u8; 16];
        let _ = getrandom::fill(&mut random);
        let nowhere: PathBuf = std::env::temp_dir().join(format!(
            "imperium-shipped-only-{}",
            imperium_api::encoding::hex(&random)
        ));
        let std = imperium_engine::ratio::lang::std_packages()
            .iter()
            .map(|package| format!("std:{}", package.name));
        harnesses::shipped()
            .into_iter()
            .map(|name| format!("user:{name}"))
            .chain(std)
            .filter_map(|name| harnesses::resolve(&name, &nowhere).ok())
            .filter(|resolved| {
                matches!(resolved.source.as_str(), "std" | "user (shipped)")
                    && (resolved.program.task_entry().is_some()
                        || resolved.program.turn_entry().is_some())
            })
            .collect()
    })
}

thread_local! {
    /// How often this thread judged the embedded packages; counted in tests only.
    static JUDGED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// What [`taken`] judged, by the list it was judged for.
pub(super) static TAKEN: Mutex<BTreeMap<Vec<String>, BTreeMap<String, String>>> =
    Mutex::new(BTreeMap::new());

/// The embedded packages `remote` (`profile.remote`) accepts, by name, with their closure
/// hashes. Judged once for each value of the list: judging a shipped one compiles it again, and
/// a report is made on every beat.
fn taken(remote: &[String]) -> BTreeMap<String, String> {
    lock(&TAKEN)
        .entry(remote.to_vec())
        .or_insert_with(|| {
            if cfg!(test) {
                JUDGED.with(|judged| judged.set(judged.get() + 1));
            }
            embedded()
                .iter()
                .filter(|resolved| harnesses::accepted_remotely(resolved, remote))
                .map(|resolved| {
                    (
                        resolved.program.name.clone(),
                        resolved.program.closure_hash.clone(),
                    )
                })
                .collect()
        })
        .clone()
}

/// The shipped profiles this computer takes work with, by name, with their closure hashes.
pub(super) fn accepted(settings: &Settings) -> BTreeMap<String, String> {
    if !settings.ratio.enabled {
        return BTreeMap::new();
    }
    taken(&settings.profile.remote)
}

/// What this computer says of its profiles in its report: none while the pool resumes no run.
pub(super) fn reported(daemon: &DaemonState, pool: &Pool) -> BTreeMap<String, String> {
    if pool.ratio_resume_on() {
        accepted(&daemon.settings())
    } else {
        BTreeMap::new()
    }
}

/// The embedded package `name` of closure hash `hash`; why there is none.
fn find(name: &str, hash: &str) -> Result<&'static Resolved, String> {
    let shown = super::plain(name, 100);
    let found = embedded()
        .iter()
        .find(|resolved| resolved.program.name == name)
        .ok_or_else(|| {
            format!(
                "this computer runs only the profiles that came with the app, and {shown} is not \
                 one of them"
            )
        })?;
    if found.program.closure_hash != hash {
        return Err(format!(
            "this computer has another version of the profile {shown}: its closure hash differs"
        ));
    }
    Ok(found)
}

/// Whether the computer that takes the work runs the profile `start` names, by its own settings.
/// A start that names none passes. No tape is kept while secrecy labels are on here, as for
/// `ratio.resume`.
pub(super) fn check(
    settings: &Settings,
    on: bool,
    start: &mut PoolSessionStart,
) -> Result<(), String> {
    let Some(name) = &start.profile else {
        return Ok(());
    };
    if !on {
        return Err("this computer runs no profiles for another one".into());
    }
    if !settings.ratio.enabled {
        return Err("`ratio.enabled` is off on this computer, so it runs no profile".into());
    }
    if start.transcript.is_some() && going(start.transcript.as_ref())?.is_none() {
        return Err("a profile starts from its brief, not from a conversation".into());
    }
    let found = find(name, start.profile_hash.as_deref().unwrap_or_default())?;
    if !taken(&settings.profile.remote).contains_key(&found.program.name) {
        return Err(format!(
            "`profile.remote` on this computer does not accept the profile {}",
            found.program.name
        ));
    }
    if settings.ratio.secrets.enabled {
        start.tape_key = None;
    }
    Ok(())
}

/// What the start of a run that goes on from a tape carries.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Going {
    /// The tape as far as the computer that sent the task holds it.
    lines: Vec<String>,
    /// The time since the run first started, the time its worker was away included.
    since_start_ms: u64,
    /// The closure hash of the profile that recorded the tape, which its header does not say.
    profile_hash: String,
}

/// Whether the start's `transcript` asks to go on from a tape.
pub(super) fn is_resume(transcript: Option<&Value>) -> bool {
    transcript.is_some_and(|transcript| transcript.get(GOING).is_some())
}

/// The tape the start's `transcript` goes on from; `None` for none or a conversation.
fn going(transcript: Option<&Value>) -> Result<Option<Going>, String> {
    let Some(going) = transcript.and_then(|transcript| transcript.get(GOING)) else {
        return Ok(None);
    };
    let refused = || "the tape to resume cannot be taken".to_string();
    let going = Going::deserialize(going).map_err(|_| refused())?;
    let size: usize = going.lines.iter().map(String::len).sum();
    let torn = |line: &String| line.contains('\n');
    if going.lines.is_empty() || size > MAX_TAPE || going.lines.iter().any(torn) {
        return Err(refused());
    }
    Ok(Some(going))
}

/// Why this Ratio does not go on from a tape that starts with `first`.
fn other_version(first: Option<&String>) -> Option<&'static str> {
    let Some(header) = first.and_then(|line| serde_json::from_str::<Value>(line).ok()) else {
        return Some("its tape has no header");
    };
    let same = header["tape"].as_u64()
        == Some(u64::from(imperium_engine::ratio::lang::tape::TAPE_VERSION))
        && header["ratio"].as_str() == Some(imperium_engine::ratio::lang::VERSION);
    (!same).then_some("it was recorded by another version of Ratio")
}

/// What a lost worker left of one task.
#[cfg(feature = "pool-ratio-resume")]
#[cfg_attr(not(test), allow(dead_code))]
pub(super) struct Left<'a> {
    pub(super) task_id: &'a str,
    /// The kept tape, checked against its chain: the worker's lines, and beside the calls they
    /// answer the answers this computer signed, each with the request it answered.
    pub(super) kept: &'a [String],
    /// The lost worker's key, which the answers were signed for.
    pub(super) worker: &'a [u8],
    /// When the run first started, in milliseconds since 1970.
    pub(super) started_ms: u64,
    /// The closure hash of the profile the lost worker ran.
    pub(super) profile_hash: &'a str,
}

/// What another worker is sent so that the run goes on there.
#[cfg(feature = "pool-ratio-resume")]
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug)]
pub(super) struct Onward {
    pub(super) epoch: u64,
    /// The start's `transcript`.
    pub(super) transcript: Value,
    /// The answers signed again for the new worker, to be sent as answers once it has started.
    pub(super) answers: Vec<approvals::Decision>,
}

/// Moves the task `left` describes to the computer `to`, whose key is `worker`: only once the old
/// worker has surely stopped ([`Handoffs::move_to`], the one lease check). Its answers are signed
/// again only where this computer's own signature holds; one that does not is left out. Nothing
/// is read but `left`: no audit file has a say.
///
/// # Errors
///
/// A pool that resumes no run, or a task that may still run on the old worker.
#[cfg(feature = "pool-ratio-resume")]
#[cfg_attr(not(test), allow(dead_code))]
#[allow(clippy::too_many_arguments)]
pub(super) fn onward(
    handoffs: &mut super::handoff::Handoffs,
    on: bool,
    left: &Left<'_>,
    to: &str,
    worker: &[u8],
    lease_s: u32,
    key: &imperium_remote_proto::keys::RelaySigningKey,
    now: tokio::time::Instant,
    now_ms: u64,
) -> Result<Onward, String> {
    if !on {
        return Err("this pool resumes no run".into());
    }
    let epoch = handoffs.move_to(left.task_id, to, lease_s, now)?;
    let mut lines = Vec::new();
    let mut answers = Vec::new();
    for line in left.kept {
        let value: Value = serde_json::from_str(line).unwrap_or_default();
        let Some(decision) = value.get("pool_decision") else {
            lines.push(line.clone());
            continue;
        };
        let request = &value["request"];
        let (Ok(decision), Some(tool)) = (
            approvals::Decision::deserialize(decision),
            request["tool"].as_str(),
        ) else {
            continue;
        };
        let asked = super::resign::TapeRequest {
            task_id: left.task_id,
            call_id: &decision.call_id,
            tool,
            arguments: &request["arguments"],
        };
        match super::resign::resign(&decision, &asked, key, left.worker, worker, epoch) {
            Ok(again) => answers.push(again),
            Err(why) => tracing::warn!(%why, "an answer is not carried over"),
        }
    }
    // A call the tape issued never reaches the new worker's loop, so its allow would be taken by
    // a later call that reads the same. The tape names no call of the sender's: past its header,
    // no allow is carried. A denial only refuses, so it stays.
    if lines.len() > 1 {
        answers.retain(|answer| !answer.allow);
    }
    let since_start_ms = now_ms.saturating_sub(left.started_ms);
    Ok(Onward {
        epoch,
        transcript: json!({GOING: Going {
            lines,
            since_start_ms,
            profile_hash: left.profile_hash.to_owned(),
        }}),
        answers,
    })
}

/// The tape lines not yet sent.
#[derive(Default)]
struct Lines {
    pending: Vec<String>,
    bytes: usize,
    sent: u64,
    over: bool,
    told: bool,
}

#[derive(Default)]
struct Tape(Mutex<Lines>);

impl std::fmt::Debug for Tape {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Tape")
    }
}

impl TapeSink for Tape {
    fn append(&self, line: &str) -> Result<(), TapeError> {
        let mut lines = lock(&self.0);
        lines.bytes = lines.bytes.saturating_add(line.len());
        // The run goes on without its tape; only a resume is lost.
        if lines.bytes > MAX_TAPE {
            lines.over = true;
            lines.pending.clear();
        } else {
            lines.pending.push(line.to_string());
        }
        Ok(())
    }
}

impl Tape {
    /// The other computer holds `lines` lines of the tape already: the next is numbered after
    /// them.
    fn go_on(&self, lines: &[String]) {
        let mut held = lock(&self.0);
        held.sent = lines.len() as u64;
        held.bytes = lines.iter().map(String::len).sum();
    }

    fn flush(&self, task: &Task) {
        let mut lines = lock(&self.0);
        if lines.over {
            if !std::mem::replace(&mut lines.told, true) {
                task.emit(json!({"kind": "tape_dropped"}));
            }
            return;
        }
        let pending = std::mem::take(&mut lines.pending);
        let mut chunk: Vec<String> = Vec::new();
        let mut size = 0;
        for line in pending {
            if size + line.len() > TAPE_EVENT && !chunk.is_empty() {
                send(task, &mut lines.sent, std::mem::take(&mut chunk));
                size = 0;
            }
            size += line.len();
            chunk.push(line);
        }
        if !chunk.is_empty() {
            send(task, &mut lines.sent, chunk);
        }
    }
}

fn send(task: &Task, sent: &mut u64, lines: Vec<String>) {
    let count = lines.len() as u64;
    task.emit(json!({"kind": "tape", "from": *sent, "lines": lines}));
    *sent += count;
}

/// A `tape` event of a worker as the engine takes it; a batch that does not read gives the tape
/// up.
pub(super) fn tape_event(event: &Value) -> RemoteEvent {
    match (
        event["from"].as_u64(),
        serde_json::from_value::<Vec<String>>(event["lines"].clone()),
    ) {
        (Some(from), Ok(lines)) => RemoteEvent::Tape { from, lines },
        _ => RemoteEvent::TapeDropped,
    }
}

/// The worker's local model as the profile's host calls it.
struct Model {
    runner: Arc<dyn Runner>,
    model: String,
    task: Arc<Task>,
    tape: Arc<Tape>,
    steps: AtomicUsize,
}

impl std::fmt::Debug for Model {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Model")
    }
}

struct Client(Arc<Model>);

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Client")
    }
}

impl ChatClient for Client {
    fn stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            let model = &self.0;
            model.task.until_live().await;
            model.tape.flush(&model.task);
            if model.steps.fetch_add(1, Ordering::SeqCst) >= session::MAX_STEPS {
                return Err(ModelError::NoAnswer("the task took too many steps".into()));
            }
            let tools: Vec<Value> = request
                .tools
                .iter()
                .map(|tool| {
                    json!({"name": tool.name, "description": tool.description,
                        "parameters": tool.parameters})
                })
                .collect();
            let infer = PoolInfer {
                model: model.model.clone(),
                request: json!({
                    "messages": request.messages,
                    "tools": tools,
                    "max_tokens": request.max_tokens,
                    "effort": request.effort,
                }),
            };
            let (deltas, _unread) = mpsc::unbounded_channel();
            let reply: Completion = model
                .runner
                .run(infer, deltas)
                .await
                .map_err(ModelError::NoAnswer)?;
            if !reply.text.is_empty() {
                on_text(&reply.text);
                model.task.emit(json!({"kind": "text", "text": reply.text}));
            }
            Ok(reply)
        })
    }
}

type Job = (DispatchCall, oneshot::Sender<Dispatched>);

/// Hands the profile's tool calls to the task's own loop, which runs them one at a time.
#[derive(Debug)]
struct Jobs(mpsc::UnboundedSender<Job>);

impl Dispatcher for Jobs {
    fn dispatch(&self, call: DispatchCall) -> DispatchFuture {
        let (reply, answer) = oneshot::channel();
        let sent = self.0.send((call, reply)).is_ok();
        Box::pin(async move {
            let gone = || Dispatched {
                text: "The task ended before this call ran, so it did not run.".to_owned(),
                outcome: CallOutcome::Failed,
            };
            if !sent {
                return gone();
            }
            answer.await.unwrap_or_else(|_| gone())
        })
    }
}

/// Runs one call of the profile as the session's own loop runs one of its model's.
async fn serve(
    task: &Task,
    place: &Place,
    tape: &Tape,
    call: &DispatchCall,
    at: usize,
) -> Dispatched {
    let refused = |text: &str| Dispatched {
        text: text.to_owned(),
        outcome: CallOutcome::Failed,
    };
    // The built-ins and agents a daemon session has are not this task's.
    if call.host.is_some() || call.agents || !call.gate.start() {
        return refused("this task has no such tool: it has read_file, list_files and run_command");
    }
    tape.flush(task);
    // The sender signs its answer over this id, so no two calls of a task share one.
    let call_id = format!("{at}-{}", call.id);
    let text = match serde_json::from_str::<Value>(&call.arguments) {
        Ok(arguments) => session::run_tool(task, place, &call_id, &call.name, &arguments).await,
        Err(_) => return refused("the arguments are not JSON"),
    };
    if call.name == "run_command"
        && let Err(error) = session::capture(task, place).await
    {
        task.emit(json!({"kind": "text", "text": format!("Not saved: {error}")}));
    }
    task.emit(json!({"kind": "result", "call_id": call_id, "text": text}));
    Dispatched {
        text,
        outcome: CallOutcome::Ok,
    }
}

/// Stops the profile's calls in flight when the task is dropped.
struct Stop(Arc<RatioHost>, CancelToken);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.stop_session();
        self.1.cancel();
    }
}

/// Says why the run starts from its brief again in place of going on.
fn not_resumed(task: &Task, why: &str) {
    let text = format!("The tape was not resumed ({why}); the brief is run again.");
    task.emit(json!({"kind": "text", "text": text}));
}

/// The tools of the session, as the profile's model is offered them.
fn specs() -> Vec<ToolSpec> {
    session::tools()
        .as_array()
        .into_iter()
        .flatten()
        .map(|tool| ToolSpec {
            name: tool["name"].as_str().unwrap_or_default().to_string(),
            description: tool["description"].as_str().unwrap_or_default().to_string(),
            parameters: tool["parameters"].clone(),
        })
        .collect()
}

fn scope(tools: &[ToolSpec]) -> Scope {
    Scope {
        tools: ToolSet::of(tools.iter().filter_map(|tool| ToolPat::parse(&tool.name))),
        location: Location::Local,
        attended: false,
        memory_writes: false,
        ..Scope::session()
    }
}

/// Runs the profile `start` names, which [`check`] passed, and returns its reply.
pub(super) async fn run(
    task: &Arc<Task>,
    start: &PoolSessionStart,
    model: &str,
    place: &Place,
    runner: &Arc<dyn Runner>,
) -> Result<String, String> {
    let name = start.profile.as_deref().unwrap_or_default();
    let found = find(name, start.profile_hash.as_deref().unwrap_or_default())?;
    let program = &found.program;
    let key = start
        .tape_key
        .as_deref()
        .and_then(approvals::hex_bytes::<32>)
        .filter(|_| start.grants.is_empty());
    let going = going(start.transcript.as_ref())?;
    let tape = Arc::new(Tape::default());
    let client = Arc::new(Model {
        runner: Arc::clone(runner),
        model: model.to_string(),
        task: Arc::clone(task),
        tape: Arc::clone(&tape),
        steps: AtomicUsize::new(0),
    });
    let clients = ChatClients::only(KIND, move |_, _| Arc::new(Client(Arc::clone(&client))));
    let runtime = Arc::new(ModelRuntime::new(clients, reqwest::Client::new(), None));
    let resolved = ResolvedModel {
        spec: format!("local:{model}"),
        // Never asked: the client of this kind asks the task's own runner.
        endpoint: Endpoint {
            base_url: "http://127.0.0.1:0".to_string(),
            api_key: None,
        },
        model: model.to_string(),
        pricing: None,
        local: false,
        context_window: None,
        kind: KIND.to_string(),
        reasoning: None,
    };
    let card = Card {
        max_output: None,
        window: None,
        prices: None,
        local: true,
        structured: Structured::None,
        logprobs: false,
        thinking_cap: false,
        reasoning_stream: false,
    };
    let mut entry = ModelEntry::new(MODEL, resolved, runtime, card);
    entry.location = Location::Local;
    let tools = specs();
    let (jobs, mut waiting) = mpsc::unbounded_channel::<Job>();
    let mut config = HostConfig::new(tokio::runtime::Handle::current(), scope(&tools));
    config.models = vec![entry];
    config.aliases = ["princeps", "default"]
        .into_iter()
        .map(|alias| (alias.to_string(), MODEL.to_string()))
        .collect();
    config.headless = true;
    config.dispatcher = Some(Arc::new(Jobs(jobs)));
    config.tool_specs = tools;
    config.system_default = if place.writer.is_some() {
        session::WRITER_SYSTEM
    } else {
        session::SYSTEM
    }
    .to_string();
    config.entry_package = program.name.clone();
    config.entry_may_replace = true;
    config.info = SessionFacts {
        id: start.task_id.clone(),
        model: model.to_string(),
        max_steps: u32::try_from(session::MAX_STEPS).unwrap_or(u32::MAX),
        ..SessionFacts::default()
    };
    let host = RatioHost::new(config);
    let cancel = CancelToken::new();
    let _stop = Stop(Arc::clone(&host), cancel.clone());
    let input = if program.task_entry().is_some() {
        EntryInput::Task(TaskStart {
            brief: start.prompt.clone(),
            title: "task".to_string(),
            ..TaskStart::default()
        })
    } else {
        EntryInput::Turn(TurnInput {
            message: start.prompt.clone(),
            index: 0,
            resumed: false,
        })
    };
    let turn = async {
        match key {
            Some(key) => {
                let sink = Arc::clone(&tape) as Arc<dyn TapeSink>;
                let resumed = going.as_ref().filter(|going| {
                    let why = other_version(going.lines.first()).or_else(|| {
                        (going.profile_hash != program.closure_hash)
                            .then_some("it was recorded by another version of the profile")
                    });
                    if let Some(why) = why {
                        not_resumed(task, why);
                    }
                    why.is_none()
                });
                match resumed {
                    Some(going) => {
                        tape.go_on(&going.lines);
                        let recorded: String = going
                            .lines
                            .iter()
                            .flat_map(|line| [line.as_str(), "\n"])
                            .collect();
                        run_entry_resumed(
                            &host,
                            program,
                            &input,
                            Limits::default(),
                            cancel.clone(),
                            key,
                            &recorded,
                            Duration::from_millis(going.since_start_ms),
                            sink,
                        )
                        .await
                    }
                    None => {
                        run_entry_durable(
                            &host,
                            program,
                            &input,
                            Limits::default(),
                            cancel.clone(),
                            key,
                            sink,
                        )
                        .await
                    }
                }
            }
            None => {
                if going.is_some() {
                    not_resumed(task, "no tape is kept for this task here");
                }
                run_entry(
                    &host,
                    program,
                    &input,
                    Limits::default(),
                    cancel.clone(),
                    TurnExtras::default(),
                )
                .await
            }
        }
    };
    let calls = async {
        let mut at = 0;
        while let Some((call, mut reply)) = waiting.recv().await {
            at += 1;
            tokio::select! {
                biased;
                // The profile gave the call up: what runs for it stops.
                () = reply.closed() => {}
                done = serve(task, place, &tape, &call, at) => {
                    let _ = reply.send(done);
                }
            }
        }
        std::future::pending::<()>().await;
    };
    let outcome = tokio::select! {
        outcome = turn => outcome,
        () = calls => Err("the task's tools are gone".to_string()),
    };
    tape.flush(task);
    match outcome?.reply {
        Ok(reply) => Ok(reply.text),
        Err((kind, message)) => Err(format!(
            "the profile {} failed: {kind}: {message}",
            program.name
        )),
    }
}

#[cfg(test)]
#[path = "ratio_run/tests.rs"]
mod tests;
