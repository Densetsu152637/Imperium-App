//! Model calls run for a paired computer (`pool.infer`), and the client that sends them.
//!
//! The computer that takes work gets the messages and the tool declarations, runs the model call
//! on one of its local models at background priority, and streams the reply back. It runs no
//! tool: the calls the model asks for go back to the sender, which runs them under its own
//! permissions.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use imperium_api::{ChatMessage, Effort, Priority, ToolCall, ToolSpec, Usage};
use imperium_models::{
    ChatClient, ChatClients, ChatFuture, ChatRequest, Completion, Endpoint, ModelError, StreamDelta,
};
use imperium_protocol::methods::{POOL_BODY_BYTES, PoolInfer, PoolRequest, PoolRight};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Semaphore, mpsc};
use tokio::task::AbortHandle;
use tokio::time::Instant;

use super::Pool;
use super::availability;
use super::lock;
use super::requests::{CANCEL, PART, REPLY, Requester};
use crate::DaemonState;

/// Starts the reply of a worker whose user is using it; the sender then runs the call itself.
const IN_USE: &str = "this computer takes no pool work now: ";

/// How often a running call looks whether the user wants the computer back.
const LOOK_EVERY: Duration = Duration::from_secs(2);

/// The key of a [`super::approvals::Decision`] on the channel.
pub(super) const DECIDE: &str = "pool_decide";
/// The key of the sending computer's approval public key, told before a session starts.
pub(super) const APPROVAL_KEY: &str = "pool_key";

/// Most requests one channel may have arriving or running at once.
const MAX_HELD: usize = 32;
/// Most bytes of request bodies one channel may have arriving or running at once.
const MAX_HELD_BYTES: u64 = 4 * POOL_BODY_BYTES;

/// The body of a `pool.infer`.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Call {
    messages: Vec<ChatMessage>,
    #[serde(default)]
    tools: Vec<Tool>,
    #[serde(default)]
    max_tokens: Option<u32>,
    #[serde(default)]
    effort: Option<Effort>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Tool {
    name: String,
    description: String,
    parameters: Value,
}

/// A finished reply.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Done {
    text: String,
    #[serde(default)]
    tool_calls: Vec<ToolCall>,
    #[serde(default)]
    prompt_tokens: Option<u64>,
    #[serde(default)]
    completion_tokens: u64,
    #[serde(default)]
    finish_reason: Option<String>,
}

impl Done {
    fn of(completion: Completion) -> Self {
        Done {
            text: completion.text,
            tool_calls: completion.tool_calls,
            prompt_tokens: completion.usage.map(|usage| usage.prompt_tokens),
            completion_tokens: completion.usage.map_or(0, |usage| usage.completion_tokens),
            finish_reason: completion.finish_reason,
        }
    }

    fn completion(self, first_token: Option<std::time::Instant>) -> Completion {
        Completion {
            text: self.text,
            tool_calls: self.tool_calls,
            // Nothing the worker says is charged.
            usage: self.prompt_tokens.map(|prompt_tokens| Usage {
                prompt_tokens,
                completion_tokens: self.completion_tokens,
                ..Usage::default()
            }),
            first_token,
            finish_reason: self.finish_reason,
        }
    }
}

/// Fragments of a reply on their way back.
pub(super) type Deltas = mpsc::UnboundedSender<(bool, String)>;
type Running = Pin<Box<dyn Future<Output = Result<Completion, String>> + Send>>;

/// Runs a model call for a paired computer.
pub(super) trait Runner: Send + Sync + 'static {
    fn run(&self, infer: PoolInfer, deltas: Deltas) -> Running;
}

/// Answers one snapshot request of the other computer.
pub(super) type Files = Arc<dyn Fn(PoolRequest) -> Result<Value, String> + Send + Sync>;

/// What a channel brings for the pool sessions, which outlive it.
pub(super) enum ToSession {
    /// A session start or cancel, or a forget, under this request id.
    Request {
        id: u64,
        request: Box<PoolRequest>,
        out: mpsc::UnboundedSender<Value>,
        heard: Arc<Mutex<Instant>>,
    },
    /// The answer to a permission request.
    Decide(Value),
    /// The sending computer's approval public key, in hex.
    Key(String),
}

/// What takes them; without it sessions are refused.
pub(super) type Sessions = Arc<dyn Fn(ToSession) + Send + Sync>;

/// The calls of one channel, on the computer that takes them. Dropped with the channel, which
/// stops every one and frees its slot.
pub(super) struct Calls {
    runner: Arc<dyn Runner>,
    /// What answers the snapshot requests; without it they are refused.
    files: Option<Files>,
    sessions: Option<Sessions>,
    /// How long a call goes on without the other computer being heard.
    lease: Duration,
    heard: Arc<Mutex<Instant>>,
    arriving: HashMap<u64, String>,
    running: HashMap<u64, AbortHandle>,
    /// The size of each running call's request body.
    sizes: HashMap<u64, usize>,
    out: mpsc::UnboundedSender<Value>,
    replies: mpsc::UnboundedReceiver<Value>,
}

impl Calls {
    pub(super) fn new(runner: Arc<dyn Runner>, lease: Duration) -> Self {
        let (out, replies) = mpsc::unbounded_channel();
        Calls {
            runner,
            files: None,
            sessions: None,
            lease,
            heard: Arc::new(Mutex::new(Instant::now())),
            arriving: HashMap::new(),
            running: HashMap::new(),
            sizes: HashMap::new(),
            out,
            replies,
        }
    }

    /// Answers the snapshot requests with `files`, which may block.
    pub(super) fn with_files(mut self, files: Files) -> Self {
        self.files = Some(files);
        self
    }

    /// Hands the session requests and decisions to `sessions`.
    pub(super) fn with_sessions(mut self, sessions: Sessions) -> Self {
        self.sessions = Some(sessions);
        self
    }

    fn to_session(&self, id: u64, request: PoolRequest) {
        if let Some(sessions) = &self.sessions {
            sessions(ToSession::Request {
                id,
                request: Box::new(request),
                out: self.out.clone(),
                heard: Arc::clone(&self.heard),
            });
        }
    }

    /// The other computer was heard: the leases are renewed.
    pub(super) fn renew(&self) {
        *lock(&self.heard) = Instant::now();
    }

    /// Takes `message` if it is about a call; `false` when it is something else.
    pub(super) fn take(&mut self, message: &Value) -> bool {
        self.running.retain(|_, task| !task.is_finished());
        let running = &self.running;
        self.sizes.retain(|id, _| running.contains_key(id));
        if let Some(id) = message.get(CANCEL).and_then(Value::as_u64) {
            self.arriving.remove(&id);
            if let Some(task) = self.running.remove(&id) {
                task.abort();
            }
            return true;
        }
        if let Some(key) = message.get(APPROVAL_KEY) {
            if let (Some(sessions), Some(key)) = (&self.sessions, key.as_str()) {
                sessions(ToSession::Key(key.to_string()));
            }
            return true;
        }
        if let Some(decision) = message.get(DECIDE) {
            if let Some(sessions) = &self.sessions {
                sessions(ToSession::Decide(decision.clone()));
            }
            return true;
        }
        let Some(part) = message.get(PART) else {
            return false;
        };
        let (Some(id), Some(data), Some(last)) = (
            part.get("id").and_then(Value::as_u64),
            part.get("data").and_then(Value::as_str),
            part.get("last").and_then(Value::as_bool),
        ) else {
            return true;
        };
        let held: usize = self.arriving.values().map(String::len).sum();
        let too_many = !self.arriving.contains_key(&id)
            && self.arriving.len() + self.running.len() >= MAX_HELD;
        // An id in use would replace the call's handle, and the call could not be stopped.
        let taken = self.running.contains_key(&id);
        let all = held + data.len() + self.sizes.values().sum::<usize>();
        if too_many
            || taken
            || (held + data.len()) as u64 > POOL_BODY_BYTES
            || all as u64 > MAX_HELD_BYTES
        {
            self.arriving.remove(&id);
            let why = "the request is over what this computer takes at once";
            let _ = self.out.send(json!({REPLY: {"id": id, "error": why}}));
            return true;
        }
        let body = self.arriving.entry(id).or_default();
        body.push_str(data);
        if last && let Some(body) = self.arriving.remove(&id) {
            self.start(id, &body);
            if self.running.contains_key(&id) {
                self.sizes.insert(id, body.len());
            }
        }
        true
    }

    fn start(&mut self, id: u64, body: &str) {
        let out = self.out.clone();
        let why = "this version of Imperium takes no such request yet";
        let request = serde_json::from_str(body);
        match &request {
            Ok(start @ (PoolRequest::SessionStart(_) | PoolRequest::SessionCancel(_)))
                if self.sessions.is_some() =>
            {
                self.to_session(id, start.clone());
                return;
            }
            // Its tasks end too; the cache is cleared below.
            Ok(forget @ PoolRequest::Forget(_)) => self.to_session(id, forget.clone()),
            _ => {}
        }
        let infer = match (request, &self.files) {
            (Ok(PoolRequest::Infer(infer)), _) => infer,
            (
                Ok(
                    request @ (PoolRequest::SnapshotHave(_)
                    | PoolRequest::SnapshotPut(_)
                    | PoolRequest::Forget(_)),
                ),
                Some(files),
            ) => {
                let files = Arc::clone(files);
                let task = tokio::task::spawn_blocking(move || {
                    let reply = match files(request) {
                        Ok(mut reply) => {
                            reply["id"] = json!(id);
                            reply
                        }
                        Err(error) => json!({"id": id, "error": error}),
                    };
                    let _ = out.send(json!({REPLY: reply}));
                });
                self.running.insert(id, task.abort_handle());
                return;
            }
            _ => {
                let _ = out.send(json!({REPLY: {"id": id, "error": why}}));
                return;
            }
        };
        let (deltas, mut fragments) = mpsc::unbounded_channel::<(bool, String)>();
        let mut running = self.runner.run(infer, deltas);
        let (heard, lease) = (Arc::clone(&self.heard), self.lease);
        let task = tokio::spawn(async move {
            let send = |thinking: bool, text: String| {
                let kind = if thinking { "thinking" } else { "text" };
                let mut reply = json!({"id": id});
                reply[kind] = Value::String(text);
                let _ = out.send(json!({REPLY: reply}));
            };
            let result = loop {
                let deadline = *lock(&heard) + lease;
                tokio::select! {
                    biased;
                    Some((thinking, text)) = fragments.recv() => send(thinking, text),
                    result = &mut running => break result,
                    () = tokio::time::sleep_until(deadline) => {
                        if Instant::now() >= *lock(&heard) + lease {
                            break Err("the lease ran out".to_string());
                        }
                    }
                }
            };
            while let Ok((thinking, text)) = fragments.try_recv() {
                send(thinking, text);
            }
            let reply = match result {
                Ok(completion) => json!({"id": id, "done": Done::of(completion)}),
                Err(error) => json!({"id": id, "error": error}),
            };
            let _ = out.send(json!({REPLY: reply}));
        });
        self.running.insert(id, task.abort_handle());
    }

    /// The next reply to send; waits for ever while there is none.
    pub(super) async fn reply(&mut self) -> Value {
        match self.replies.recv().await {
            Some(reply) => reply,
            None => std::future::pending().await,
        }
    }
}

impl Drop for Calls {
    fn drop(&mut self) {
        for task in self.running.values() {
            task.abort();
        }
    }
}

/// The models this computer offers: its downloaded local ones that `pool.worker.models` allows.
pub(super) fn offered(daemon: &DaemonState) -> Vec<String> {
    let settings = daemon.settings();
    let allowed = &settings.pool.worker.models;
    let Some(local) = daemon.local_runtime() else {
        return Vec::new();
    };
    let local: Arc<dyn imperium_api::LocalModels> = local.supervisor.clone();
    settings
        .models
        .catalog
        .iter()
        .filter_map(|row| row.spec.split_once(':'))
        .filter(|(endpoint, model)| {
            imperium_config::is_local_endpoint(endpoint)
                && local.has_model(model)
                && (allowed.is_empty()
                    || allowed.iter().any(|allowed| {
                        allowed == model || *allowed == format!("{endpoint}:{model}")
                    }))
        })
        .map(|(_, model)| model.to_string())
        .collect()
}

/// Runs calls on this daemon's local models, `pool.worker.max_concurrent` at once.
pub(super) struct DaemonRunner {
    pub(super) daemon: Weak<DaemonState>,
    /// Weak: the pool holds the sessions that hold a runner.
    pub(super) pool: Weak<Pool>,
    pub(super) slots: Arc<Semaphore>,
}

impl Runner for DaemonRunner {
    fn run(&self, infer: PoolInfer, deltas: Deltas) -> Running {
        Box::pin(run_offered(
            self.daemon.clone(),
            self.pool.clone(),
            Arc::clone(&self.slots),
            infer,
            deltas,
        ))
    }
}

/// Runs `infer` if this computer offers its model, once a pool slot is free.
async fn run_offered(
    daemon: Weak<DaemonState>,
    pool: Weak<Pool>,
    slots: Arc<Semaphore>,
    infer: PoolInfer,
    deltas: Deltas,
) -> Result<Completion, String> {
    let _slot = slots
        .acquire_owned()
        .await
        .map_err(|_| "this computer is stopping".to_string())?;
    let (Some(daemon), Some(pool)) = (daemon.upgrade(), pool.upgrade()) else {
        return Err("this computer is stopping".into());
    };
    if !offered(&daemon).contains(&infer.model) {
        return Err("this computer does not offer that model".into());
    }
    let call: Call = serde_json::from_value(infer.request)
        .map_err(|_| "the request cannot be read".to_string())?;
    // Each model call is a step: none starts while the user wants the computer.
    if let Some(why) = availability::yields(&daemon, &pool.worker) {
        return Err(format!("{IN_USE}{why}"));
    }
    let running = run_local(&daemon, &infer.model, &call, "pool", move |delta| {
        let _ = deltas.send(match delta {
            StreamDelta::Text(text) => (false, text.to_string()),
            StreamDelta::Thinking(text) => (true, text.to_string()),
        });
    });
    let wanted = async {
        loop {
            tokio::time::sleep(LOOK_EVERY).await;
            if let Some(why) = availability::yields(&daemon, &pool.worker) {
                break why;
            }
        }
    };
    let why = tokio::select! {
        done = running => return done,
        why = wanted => why,
    };
    // The call is dropped by now. The model goes too, unless something else is using it.
    if let Some(local) = daemon.local_runtime() {
        let _ = local.supervisor.unload(&infer.model).await;
    }
    Err(format!("{IN_USE}{why}"))
}

/// One call on a local model of this computer, at background priority.
async fn run_local(
    daemon: &DaemonState,
    model: &str,
    call: &Call,
    holder: &str,
    mut on_delta: impl FnMut(StreamDelta<'_>) + Send,
) -> Result<Completion, String> {
    let local = daemon
        .local_runtime()
        .ok_or("no local models can run here")?;
    let local: Arc<dyn imperium_api::LocalModels> = local.supervisor.clone();
    let lease = local
        .acquire_as(model, holder, Priority::Background)
        .await?;
    let endpoint = Endpoint {
        base_url: lease.base_url.clone(),
        api_key: None,
    };
    let client = ChatClients::default()
        .build("llamacpp", &reqwest::Client::new(), endpoint)
        .ok_or("no client for local models")?;
    let tools: Vec<ToolSpec> = call
        .tools
        .iter()
        .map(|tool| ToolSpec {
            name: tool.name.clone(),
            description: tool.description.clone(),
            parameters: tool.parameters.clone(),
        })
        .collect();
    let request = ChatRequest {
        model,
        messages: &call.messages,
        tools: &tools,
        slot: lease.slot,
        max_tokens: match (call.max_tokens, lease.max_tokens) {
            (Some(asked), Some(room)) => Some(asked.min(room)),
            (asked, room) => asked.or(room),
        },
        effort: call.effort,
    };
    client
        .stream_deltas(request, &mut on_delta)
        .await
        .map_err(|error| error.to_string())
}

/// Where the worker a `pool/<worker>/<model>` call is for, and the local fallback.
pub(super) struct PoolClient {
    pool: Weak<Pool>,
    worker: String,
    /// The model was resolved as local (`pool-local`): it must not go over the relay.
    local_only: bool,
}

impl PoolClient {
    /// The client for the worker named `worker` (its name or id).
    fn worker(&self) -> Option<(Arc<Pool>, super::peers::Peer)> {
        let pool = self.pool.upgrade()?;
        let peer = pool
            .peers
            .list()
            .into_iter()
            .find(|peer| peer.uses && (peer.id == self.worker || peer.name == self.worker))?;
        Some((pool, peer))
    }
}

impl std::fmt::Debug for PoolClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PoolClient")
            .field("worker", &self.worker)
            .finish_non_exhaustive()
    }
}

/// Why a call to a worker gave no reply.
enum Failed {
    /// The worker could not be reached or was lost: the local model takes over.
    Lost,
    Refused(String),
}

async fn ask(
    requester: Requester,
    request: &PoolRequest,
    on_delta: &mut (dyn FnMut(StreamDelta<'_>) + Send),
) -> Result<Completion, Failed> {
    let mut pending = requester.send(request).await.map_err(Failed::Refused)?;
    let mut first_token = None;
    loop {
        let reply = pending.next().await.ok_or(Failed::Lost)?;
        let text = |field| reply.get(field).and_then(Value::as_str);
        if let Some(text) = text("text") {
            first_token.get_or_insert_with(std::time::Instant::now);
            on_delta(StreamDelta::Text(text));
        } else if let Some(text) = text("thinking") {
            first_token.get_or_insert_with(std::time::Instant::now);
            on_delta(StreamDelta::Thinking(text));
        } else if let Some(error) = text("error") {
            let error = super::plain(error, 400);
            pending.finished();
            // A worker in use is as good as lost for this call.
            return Err(if error.starts_with(IN_USE) {
                Failed::Lost
            } else {
                Failed::Refused(error)
            });
        } else {
            let done = reply.get("done").cloned().unwrap_or_default();
            pending.finished();
            return serde_json::from_value::<Done>(done)
                .map(|done| done.completion(first_token))
                .map_err(|_| Failed::Refused("its reply cannot be read".into()));
        }
    }
}

impl ChatClient for PoolClient {
    fn stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            let mut on_delta = |delta: StreamDelta<'_>| {
                if let StreamDelta::Text(text) = delta {
                    on_text(text);
                }
            };
            self.stream_deltas(request, &mut on_delta).await
        })
    }

    fn stream_deltas<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            let failed = |why: String| ModelError::Decode(format!("pool worker: {why}"));
            let (pool, peer) = self
                .worker()
                .ok_or_else(|| failed("no paired worker has that name".into()))?;
            let call = Call {
                messages: request.messages.to_vec(),
                tools: request
                    .tools
                    .iter()
                    .map(|tool| Tool {
                        name: tool.name.clone(),
                        description: tool.description.clone(),
                        parameters: tool.parameters.clone(),
                    })
                    .collect(),
                max_tokens: request.max_tokens,
                effort: request.effort,
            };
            let infer = PoolRequest::Infer(PoolInfer {
                model: request.model.to_string(),
                request: serde_json::to_value(&call).map_err(|error| failed(error.to_string()))?,
            });
            // The channel may have fallen back to the relay since the model was resolved.
            #[cfg(feature = "pool-relay")]
            let relayed = self.local_only && pool.over_relay(&peer.id, PoolRight::Uses);
            #[cfg(not(feature = "pool-relay"))]
            let relayed = false;
            let requester = pool
                .requester(&peer.id, PoolRight::Uses)
                .filter(|_| !relayed);
            let answered = match requester {
                Some(requester) => ask(requester, &infer, on_delta).await,
                None => Err(Failed::Lost),
            };
            match answered {
                Ok(completion) => Ok(completion),
                Err(Failed::Refused(why)) => Err(failed(why)),
                Err(Failed::Lost) => {
                    let daemon = pool
                        .owner
                        .upgrade()
                        .ok_or_else(|| failed("this computer is stopping".into()))?;
                    let model = fallback(&daemon, request.model).ok_or_else(|| {
                        failed("it was lost and no local model can take over".into())
                    })?;
                    on_delta(StreamDelta::Thinking(
                        "\n(The pool worker was lost or is in use; this computer's model takes over.)\n",
                    ));
                    run_local(&daemon, &model, &call, "pool-fallback", on_delta)
                        .await
                        .map_err(failed)
                }
            }
        })
    }

    fn first_use_notice(&self) -> Option<String> {
        let (pool, peer) = self.worker()?;
        pool.first_use(&peer)
    }
}

/// The local model that takes over from a lost worker: the same one if this computer has it,
/// else the default, if that is local.
fn fallback(daemon: &DaemonState, model: &str) -> Option<String> {
    let local = daemon.local_runtime()?;
    let local: Arc<dyn imperium_api::LocalModels> = local.supervisor.clone();
    if local.has_model(model) {
        return Some(model.to_string());
    }
    let settings = daemon.settings();
    let (endpoint, default) = settings.models.default.as_deref()?.split_once(':')?;
    (imperium_config::is_local_endpoint(endpoint) && local.has_model(default))
        .then(|| default.to_string())
}

/// Adds the client of `pool/...` models to `clients`.
pub(crate) fn register(clients: &mut ChatClients, daemon: &Arc<DaemonState>) {
    let Ok(pool) = super::of(daemon) else {
        return;
    };
    let pool = Arc::downgrade(&pool);
    clients.set_placer(Arc::new(super::placement::Placer::new(pool.clone())));
    for kind in ["pool", "pool-local"] {
        let pool = pool.clone();
        clients.register(kind, move |_http, endpoint| {
            Arc::new(PoolClient {
                pool: pool.clone(),
                worker: endpoint.base_url,
                local_only: kind == "pool-local",
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::requests;
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Says one word, then either finishes or runs until it is dropped.
    struct Fake {
        finishes: bool,
        running: Arc<AtomicUsize>,
    }

    struct Counted(Arc<AtomicUsize>);

    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    impl Runner for Fake {
        fn run(&self, infer: PoolInfer, deltas: Deltas) -> Running {
            self.running.fetch_add(1, Ordering::SeqCst);
            let counted = Counted(Arc::clone(&self.running));
            let finishes = self.finishes;
            Box::pin(async move {
                let _counted = counted;
                let _ = deltas.send((false, infer.model));
                if !finishes {
                    std::future::pending::<()>().await;
                }
                Ok(Completion {
                    text: "done".into(),
                    ..Completion::default()
                })
            })
        }
    }

    fn calls(finishes: bool) -> (Calls, Arc<AtomicUsize>) {
        let running = Arc::new(AtomicUsize::new(0));
        let fake = Fake {
            finishes,
            running: Arc::clone(&running),
        };
        (Calls::new(Arc::new(fake), Duration::from_secs(30)), running)
    }

    fn body() -> String {
        serde_json::to_string(&PoolRequest::Infer(PoolInfer {
            model: "m".into(),
            request: json!({}),
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn a_call_streams_back_to_the_computer_that_asked() {
        let (mut calls, _) = calls(true);
        let (requester, mut outbox) = requests::pair();
        let asking = tokio::spawn(async move {
            let request = serde_json::from_str(&body()).unwrap();
            let mut seen = String::new();
            let done = ask(requester, &request, &mut |delta| {
                if let StreamDelta::Text(text) = delta {
                    seen.push_str(text);
                }
            })
            .await;
            (seen, done.ok().map(|done| done.text))
        });
        assert!(calls.take(&outbox.next().await));
        assert!(outbox.route(calls.reply().await));
        assert!(outbox.route(calls.reply().await));
        assert_eq!(asking.await.unwrap(), ("m".into(), Some("done".into())));
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_stops_when_its_lease_runs_out_or_its_channel_ends() {
        let part = json!({PART: {"id": 1, "data": body(), "last": true}});
        let (mut held, running) = calls(false);
        assert!(held.take(&part));
        assert_eq!(held.reply().await[REPLY]["text"], "m");
        tokio::time::sleep(Duration::from_secs(20)).await;
        held.renew();
        tokio::time::sleep(Duration::from_secs(20)).await;
        assert_eq!(running.load(Ordering::SeqCst), 1);
        assert_eq!(held.reply().await[REPLY]["error"], "the lease ran out");
        assert_eq!(running.load(Ordering::SeqCst), 0);

        let (mut dropped, running) = calls(false);
        assert!(dropped.take(&part));
        assert_eq!(dropped.reply().await[REPLY]["text"], "m");
        drop(dropped);
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(running.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_call_given_up_stops_and_other_messages_are_left_alone() {
        let (mut calls, running) = calls(false);
        assert!(calls.take(&json!({PART: {"id": 1, "data": body(), "last": true}})));
        calls.reply().await;
        assert!(calls.take(&json!({CANCEL: 1})));
        tokio::task::yield_now().await;
        assert_eq!(running.load(Ordering::SeqCst), 0);
        assert!(!calls.take(&json!({"id": 1, "method": "pool.hello"})));
    }

    #[tokio::test]
    async fn a_call_id_in_use_is_refused() {
        let (mut calls, running) = calls(false);
        let part = json!({PART: {"id": 1, "data": body(), "last": true}});
        for _ in 0..100 {
            assert!(calls.take(&part));
        }
        tokio::task::yield_now().await;
        assert!(running.load(Ordering::SeqCst) <= 1);
        drop(calls);
        tokio::task::yield_now().await;
        assert_eq!(running.load(Ordering::SeqCst), 0);
    }
}
