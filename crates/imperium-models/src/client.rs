//! Model clients behind one trait, so the agent loop streams completions without knowing which
//! API an endpoint speaks. Clients are built by an endpoint's `kind` from [`ChatClients`]; the
//! built-in kinds speak the OpenAI-compatible Chat Completions API or, under `anthropic`,
//! Anthropic Messages, and a client for another API (such as OpenAI Responses) is registered
//! under a new kind.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;

use serde_json::Value;

use crate::anthropic::AnthropicMessages;
use crate::chat::{
    ChatRequest, Completion, Endpoint, ModelError, RawRequest, ReasoningStyle, SeamWire,
    StreamDelta, stream_chat_deltas, stream_chat_seam, stream_chat_with, stream_completion,
};
use crate::imperium::ImperiumClient;
use crate::llamacpp;
use crate::seam::{Enforced, RequestSeam, SamplingFields, SeamCompletion, SeamSupport};

/// A streamed completion: its text, tool calls, and the usage the provider reported.
pub type ChatFuture<'a> = Pin<Box<dyn Future<Output = Result<Completion, ModelError>> + Send + 'a>>;
/// A completion with the seam's results.
pub type SeamFuture<'a> =
    Pin<Box<dyn Future<Output = Result<SeamCompletion, ModelError>> + Send + 'a>>;
/// An answer from a model's server about its tokenizer or context.
pub type TokenFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, ModelError>> + Send + 'a>>;

/// Calls one model endpoint.
pub trait ChatClient: Send + Sync + fmt::Debug {
    /// Streams a completion, calling `on_text` with each text fragment as it arrives.
    fn stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a>;

    /// [`ChatClient::stream`] that also hands over the model's reasoning as
    /// [`StreamDelta::Thinking`] fragments, for display. A client that does not stream
    /// reasoning keeps this default, which delivers only the reply text.
    fn stream_deltas<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            let mut on_text = |text: &str| on_delta(StreamDelta::Text(text));
            self.stream(request, &mut on_text).await
        })
    }

    /// A notice to show the user before the first call through this client, such as where it
    /// sends the conversation; `None` when there is nothing to say (any more).
    fn first_use_notice(&self) -> Option<String> {
        None
    }

    /// The model's own tokenizer, when its server offers one; context breakdowns then count
    /// exactly instead of estimating.
    fn tokenizer(&self) -> Option<&dyn Tokenizer> {
        None
    }

    /// What this client does with a [`RequestSeam`]. The default sends none of it.
    fn seam_support(&self) -> SeamSupport {
        SeamSupport::default()
    }

    /// [`ChatClient::stream_deltas`] with the request's seam. A client that sends none of the
    /// seam's fields (the default) answers as `stream_deltas` does and reports no log
    /// probabilities and no enforced schema, so the caller can tell what was not applied.
    fn stream_seam<'a>(
        &'a self,
        request: ChatRequest<'a>,
        seam: &'a RequestSeam,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> SeamFuture<'a> {
        let _ = seam;
        Box::pin(async move {
            Ok(SeamCompletion {
                completion: self.stream_deltas(request, on_delta).await?,
                ..SeamCompletion::default()
            })
        })
    }

    /// A raw completion (no chat template) on the endpoint's completions route, streamed to
    /// `on_text`; only a client whose [`SeamSupport::raw`] is true has one.
    fn stream_raw<'a>(
        &'a self,
        request: RawRequest<'a>,
        seam: &'a RequestSeam,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> SeamFuture<'a> {
        let _ = (request, seam, on_text);
        Box::pin(async {
            Err(ModelError::Decode(
                "this client has no completions route".to_owned(),
            ))
        })
    }
}

/// A model server's tokenizer and what it reports about itself.
pub trait Tokenizer: Send + Sync {
    /// Identifies the server, so counts, refusals, and its context window are kept per server.
    fn server(&self) -> &str;

    /// The tokens the model reads for `text`, without BOS and with special tokens parsed as
    /// the chat template's output is.
    fn count_tokens<'a>(&'a self, text: &'a str) -> TokenFuture<'a, u64>;

    /// The tokens the chat template renders for `messages` and `tools` (OpenAI wire shapes).
    fn template_tokens<'a>(
        &'a self,
        messages: &'a Value,
        tools: &'a [Value],
    ) -> TokenFuture<'a, u64>;

    /// The tokens the model reads for `messages` (OpenAI wire shapes), images included, as its
    /// server counts them for the model it serves. A server that cannot say is an error: this
    /// count is never an estimate.
    fn input_tokens<'a>(&'a self, _messages: &'a Value) -> TokenFuture<'a, u64> {
        Box::pin(async {
            Err(ModelError::Decode(
                "this server counts no image input".to_owned(),
            ))
        })
    }

    /// The context window one request gets, if the server reports it.
    fn context_window(&self) -> TokenFuture<'_, Option<u64>>;
}

/// An OpenAI-compatible Chat Completions endpoint (hosted providers, vLLM, Ollama, LM Studio).
#[derive(Debug, Clone)]
pub struct OpenAiCompatible {
    http: reqwest::Client,
    endpoint: Endpoint,
    /// Fields merged into every request body (such as `chat_template_kwargs`), over what the
    /// client writes itself.
    extra_body: Option<Value>,
}

impl OpenAiCompatible {
    pub fn new(http: reqwest::Client, endpoint: Endpoint) -> Self {
        OpenAiCompatible {
            http,
            endpoint,
            extra_body: None,
        }
    }

    /// The same client with the fields of the JSON object `extra` added to every request body
    /// (a field the client writes itself is replaced), for server options this client does not
    /// know, such as llama.cpp's `chat_template_kwargs`. Anything that is not an object is
    /// ignored.
    #[must_use]
    pub fn with_extra_body(mut self, extra: Value) -> Self {
        self.extra_body = extra.is_object().then_some(extra);
        self
    }
}

impl OpenAiCompatible {
    /// What this endpoint takes of the seam, by who serves it: OpenAI and OpenRouter take a
    /// strict `json_schema` response format and log probabilities; any other endpoint is sent
    /// neither (its reply is validated by the caller), and has no raw completions route. Every
    /// endpoint takes `top_p`, `seed` and `frequency_penalty`; `top_k` and `min_p` go only to
    /// OpenRouter, since OpenAI refuses fields it does not know.
    fn support(&self) -> SeamSupport {
        let on = |domain: &str| crate::chat::on_host(&self.endpoint.base_url, domain);
        let known = on("openai.com") || on("openrouter.ai");
        let extended = on("openrouter.ai");
        SeamSupport {
            schema: known.then_some(Enforced::Native),
            logprobs: known,
            raw: false,
            // Any OpenAI-compatible endpoint takes a temperature (a reasoning model is sent
            // none, by its id).
            temperature: true,
            sampling: SamplingFields {
                top_k: extended,
                min_p: extended,
                ..SamplingFields::ALL
            },
            // OpenAI refuses fields it does not know.
            thinking_switch: false,
        }
    }

    fn seam_stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        seam: &'a RequestSeam,
        support: SeamSupport,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> SeamFuture<'a> {
        Box::pin(stream_chat_seam(
            &self.http,
            &self.endpoint,
            request,
            self.extra_body.as_ref(),
            Some(SeamWire {
                seam: Some(seam),
                support,
            }),
            on_delta,
        ))
    }
}

impl ChatClient for OpenAiCompatible {
    fn seam_support(&self) -> SeamSupport {
        self.support()
    }

    fn stream_seam<'a>(
        &'a self,
        request: ChatRequest<'a>,
        seam: &'a RequestSeam,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> SeamFuture<'a> {
        self.seam_stream(request, seam, self.support(), on_delta)
    }

    fn stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(stream_chat_with(
            &self.http,
            &self.endpoint,
            request,
            self.extra_body.as_ref(),
            on_text,
        ))
    }

    fn stream_deltas<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(stream_chat_deltas(
            &self.http,
            &self.endpoint,
            request,
            self.extra_body.as_ref(),
            on_delta,
        ))
    }
}

/// A llama.cpp server: the OpenAI-compatible API plus its tokenizer (`/tokenize`,
/// `/apply-template`) and properties (`/props`).
#[derive(Debug, Clone)]
pub struct LlamaCpp {
    chat: OpenAiCompatible,
    root: String,
}

impl LlamaCpp {
    pub fn new(http: reqwest::Client, endpoint: Endpoint) -> Self {
        let root = llamacpp::server_root(&endpoint.base_url).to_string();
        LlamaCpp {
            chat: OpenAiCompatible::new(http, endpoint),
            root,
        }
    }
}

impl ChatClient for LlamaCpp {
    /// A llama.cpp server enforces a schema by grammar, gives log probabilities and has a
    /// completions route.
    fn seam_support(&self) -> SeamSupport {
        SeamSupport {
            schema: Some(Enforced::Grammar),
            logprobs: true,
            raw: true,
            temperature: true,
            // llama.cpp takes every sampling field.
            sampling: SamplingFields::ALL,
            thinking_switch: true,
        }
    }

    fn stream_seam<'a>(
        &'a self,
        request: ChatRequest<'a>,
        seam: &'a RequestSeam,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> SeamFuture<'a> {
        self.chat
            .seam_stream(request, seam, self.seam_support(), on_delta)
    }

    fn stream_raw<'a>(
        &'a self,
        request: RawRequest<'a>,
        seam: &'a RequestSeam,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> SeamFuture<'a> {
        Box::pin(stream_completion(
            &self.chat.http,
            &self.chat.endpoint,
            request,
            seam,
            self.seam_support(),
            on_text,
        ))
    }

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
        // Through the seam, whose support marks the request as one to a llama.cpp server.
        Box::pin(async move {
            let seam = RequestSeam::default();
            let sent = self.stream_seam(request, &seam, on_delta).await?;
            Ok(sent.completion)
        })
    }

    fn tokenizer(&self) -> Option<&dyn Tokenizer> {
        Some(self)
    }
}

impl Tokenizer for LlamaCpp {
    fn server(&self) -> &str {
        &self.root
    }

    fn count_tokens<'a>(&'a self, text: &'a str) -> TokenFuture<'a, u64> {
        Box::pin(llamacpp::count_tokens(
            &self.chat.http,
            &self.chat.endpoint,
            text,
        ))
    }

    fn template_tokens<'a>(
        &'a self,
        messages: &'a Value,
        tools: &'a [Value],
    ) -> TokenFuture<'a, u64> {
        Box::pin(llamacpp::template_tokens(
            &self.chat.http,
            &self.chat.endpoint,
            messages,
            tools,
        ))
    }

    fn input_tokens<'a>(&'a self, messages: &'a Value) -> TokenFuture<'a, u64> {
        Box::pin(llamacpp::input_tokens(
            &self.chat.http,
            &self.chat.endpoint,
            messages,
        ))
    }

    fn context_window(&self) -> TokenFuture<'_, Option<u64>> {
        Box::pin(llamacpp::context_window(
            &self.chat.http,
            &self.chat.endpoint,
        ))
    }
}

/// Whether an endpoint is called over Anthropic's Messages API: every endpoint of kind
/// `anthropic`, and one of the default kind on `anthropic.com`.
pub fn uses_messages_api(kind: &str, base_url: &str) -> bool {
    kind == "anthropic"
        || (kind == DEFAULT_KIND
            && ReasoningStyle::for_base_url(base_url) == ReasoningStyle::AnthropicThinking)
}

/// Whether `base_url` names this machine (a literal loopback address or `localhost`).
pub fn is_this_machine(base_url: &str) -> bool {
    local_client(base_url).is_some()
}

/// A client for `base_url` that follows no redirect: pinned to this machine when it is this one.
pub(crate) fn client_without_redirects(base_url: &str) -> reqwest::Client {
    local_client(base_url).unwrap_or_else(no_redirect_client)
}

/// vLLM's token count of `text`, over a client that follows no redirect; `None` when the server
/// does not answer it within the tokenizer's timeout.
pub async fn vllm_token_count(endpoint: &Endpoint, model: &str, text: &str) -> Option<u64> {
    let http = local_client(&endpoint.base_url).unwrap_or_else(no_redirect_client);
    llamacpp::vllm_count_tokens(&http, endpoint, model, text)
        .await
        .ok()
}

/// Builds a client for an endpoint, sharing the session's HTTP client.
pub type ChatClientBuilder =
    Box<dyn Fn(&reqwest::Client, Endpoint) -> Arc<dyn ChatClient> + Send + Sync>;

/// Client builders by endpoint `kind`. The default has:
///
/// - `openai`: an OpenAI-compatible endpoint. One on this machine may be llama.cpp, so it is
///   built as [`LlamaCpp`]; a server that refuses the tokenizer is not asked again.
/// - `llamacpp`: a llama.cpp server, always asked for its tokenizer.
/// - `imperium`: the Imperium Cloud gateway ([`ImperiumClient`]).
/// - `anthropic`: Anthropic's Messages API ([`AnthropicMessages`]). An `openai` endpoint on
///   `anthropic.com` gets it too (see [`uses_messages_api`]).
pub struct ChatClients {
    builders: Vec<(String, ChatClientBuilder)>,
    placer: Option<Arc<dyn PoolPlacer>>,
}

/// A subagent's local model calls, asking the pool where they may run.
#[derive(Debug, Clone, Copy)]
pub struct PlaceAsk<'a> {
    /// The local model's id.
    pub model: &'a str,
    /// The computer the call or the agent file named.
    pub machine: Option<&'a str>,
    /// The subagent writes files.
    pub writes: bool,
    /// The task may use only local models.
    pub confined_local: bool,
}

/// The worker chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub id: String,
    pub name: String,
    /// Whether it counts as local (`pool.counts_as_local`).
    pub counts_as_local: bool,
}

/// Chooses the pool worker for a subagent's model calls.
pub trait PoolPlacer: Send + Sync {
    /// `None`: no computer was named and nothing is placed automatically. `Err` says why the
    /// calls stay here.
    fn place(&self, ask: &PlaceAsk<'_>) -> Option<Result<Placed, String>>;

    /// What a subagent that runs as a whole on a worker would take with it. Nothing is sent
    /// before [`RemoteOffer::start`].
    fn offer(&self, ask: RemoteAsk) -> RemoteFuture<'_, Result<Box<dyn RemoteOffer>, String>> {
        let _ = ask;
        Box::pin(async { Err("this pool runs no subagents on its workers".to_string()) })
    }

    /// How long until a lost worker has surely stopped `task`; zero when it has.
    fn free_in(&self, task: &LostTask) -> std::time::Duration {
        let _ = task;
        std::time::Duration::ZERO
    }

    /// Takes a lost worker's task back to this computer. Refused while the worker may still be
    /// running it; the worker is told to forget it when next connected.
    fn take_back(&self, task: &LostTask) -> Result<(), String> {
        let _ = task;
        Ok(())
    }

    /// Whether a start may name a Ratio profile (the seam `ratio_resume_on`).
    fn profiles_on(&self) -> bool {
        false
    }

    /// Whether `worker` (as [`Placed::id`]) said it runs the shipped profile `name` of the
    /// closure hash `closure_hash`; why not.
    fn accepts_profile(&self, worker: &str, name: &str, closure_hash: &str) -> Result<(), String> {
        let _ = (worker, closure_hash);
        Err(format!("this pool runs no profile `{name}` on its workers"))
    }

    /// Ends a lost worker's task; the worker is told to stop when next connected.
    fn drop_task(&self, task: &LostTask) {
        let _ = task;
    }

    /// Whether `task` is to resume by itself once [`PoolPlacer::free_in`] has passed.
    fn resumes_by_itself(&self, task: &LostTask) -> bool {
        let _ = task;
        false
    }
}

/// A task on a worker that is gone, as it was saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LostTask {
    pub peer: String,
    pub task_id: String,
    pub epoch: u64,
    /// The lease the worker reported for this task.
    pub lease_s: u32,
    pub writer: bool,
}

pub type RemoteFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// A read-only subagent to run on a worker.
pub struct RemoteAsk {
    /// The worker's id, as [`Placed::id`].
    pub worker: String,
    /// The worker's local model.
    pub model: String,
    /// The asking session's id.
    pub session: String,
    pub project: std::path::PathBuf,
    /// Whether the user's rules call a project path secret; such a file is not sent.
    pub guarded: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    /// The shipped Ratio profile the task runs, by name and closure hash, never its source.
    pub profile: Option<(String, String)>,
    /// The key of the tape the worker sends, in hex; `None` asks for no tape.
    pub tape_key: Option<String>,
}

/// A snapshot made and not yet sent.
pub trait RemoteOffer: Send {
    fn sent(&self) -> &[String];
    /// Each path left out, and why.
    fn left_out(&self) -> Vec<(String, String)>;
    /// Whether the user already allowed this project to be sent to this worker.
    fn approved(&self) -> bool;
    /// Records the user's yes, sends the snapshot and starts the task.
    fn start(
        self: Box<Self>,
        prompt: String,
    ) -> RemoteFuture<'static, Result<Box<dyn RemoteTask>, String>>;
}

/// What a running task says.
#[derive(Debug, Clone, PartialEq)]
pub enum RemoteEvent {
    /// A call the worker made or asks to make, for the record.
    Ran {
        tool: String,
        arguments: serde_json::Value,
    },
    /// A call that waits for [`RemoteTask::decide`]. With `refused` it may only be denied.
    Permission {
        call_id: String,
        tool: String,
        arguments: serde_json::Value,
        refused: Option<String>,
    },
    /// Lines of the profile's tape, the first at `from`. The worker is not trusted with them.
    Tape {
        from: u64,
        lines: Vec<String>,
    },
    /// The worker stopped sending its tape.
    TapeDropped,
    /// An answer this computer signed, to be kept beside the call it answers.
    Signed {
        call_id: String,
        decision: serde_json::Value,
    },
    Done(String),
    Failed(String),
    /// The worker is gone: the task is interrupted and is not retried.
    Lost,
}

/// A task running on a worker; dropping it cancels the task there.
pub trait RemoteTask: Send {
    /// The id the worker knows the task by and the lease it reported.
    fn sent_as(&self) -> (String, u32) {
        (String::new(), 0)
    }
    fn next(&mut self) -> RemoteFuture<'_, RemoteEvent>;
    fn decide<'a>(&'a mut self, call_id: &'a str, allow: bool) -> RemoteFuture<'a, ()>;
}

/// The kind endpoints have unless configured otherwise.
pub const DEFAULT_KIND: &str = "openai";

impl Default for ChatClients {
    fn default() -> Self {
        let mut clients = ChatClients {
            builders: Vec::new(),
            placer: None,
        };
        clients.register(DEFAULT_KIND, |http, endpoint| {
            // Anthropic's own host is called over its Messages API, where the effort takes
            // effect, so no config or saved data has to change. It follows no redirect.
            if uses_messages_api(DEFAULT_KIND, &endpoint.base_url) {
                return Arc::new(AnthropicMessages::new(endpoint));
            }
            // A tokenizer is asked only of an endpoint that is this machine, over a client that
            // connects to exactly the addresses checked and follows no redirect.
            if let Some(local) = local_client(&endpoint.base_url) {
                Arc::new(LlamaCpp::new(local, endpoint))
            } else {
                Arc::new(OpenAiCompatible::new(http.clone(), endpoint))
            }
        });
        // A llama.cpp server is trusted with the tokenizer, not with a redirect: whatever its
        // address, this client follows none and uses no proxy.
        clients.register("llamacpp", |_http, endpoint| {
            let http = local_client(&endpoint.base_url).unwrap_or_else(no_redirect_client);
            Arc::new(LlamaCpp::new(http, endpoint))
        });
        // The gateway client makes its own HTTP client, which never follows a redirect.
        clients.register("imperium", |_http, endpoint| {
            Arc::new(ImperiumClient::new(endpoint))
        });
        // It makes its own HTTP client, which never follows a redirect.
        clients.register("anthropic", |_http, endpoint| {
            Arc::new(AnthropicMessages::new(endpoint))
        });
        clients
    }
}

impl ChatClients {
    /// A registry that holds one client and none of the built-in ones, so it can reach only
    /// what `builder` does.
    pub fn only(
        kind: &str,
        builder: impl Fn(&reqwest::Client, Endpoint) -> Arc<dyn ChatClient> + Send + Sync + 'static,
    ) -> Self {
        let mut clients = ChatClients {
            builders: Vec::new(),
            placer: None,
        };
        clients.register(kind, builder);
        clients
    }

    /// Adds a client under `kind`, replacing any client already registered for it.
    pub fn set_placer(&mut self, placer: Arc<dyn PoolPlacer>) {
        self.placer = Some(placer);
    }

    /// Set where this build and daemon have a pool.
    pub fn placer(&self) -> Option<&Arc<dyn PoolPlacer>> {
        self.placer.as_ref()
    }

    pub fn register(
        &mut self,
        kind: &str,
        builder: impl Fn(&reqwest::Client, Endpoint) -> Arc<dyn ChatClient> + Send + Sync + 'static,
    ) {
        self.builders.retain(|(existing, _)| existing != kind);
        self.builders.push((kind.to_string(), Box::new(builder)));
    }

    /// A client for `endpoint`, or `None` when no client is registered for `kind`.
    pub fn build(
        &self,
        kind: &str,
        http: &reqwest::Client,
        endpoint: Endpoint,
    ) -> Option<Arc<dyn ChatClient>> {
        self.builders
            .iter()
            .find(|(existing, _)| existing == kind)
            .map(|(_, builder)| builder(http, endpoint))
    }

    /// The registered kinds, in registration order.
    pub fn kinds(&self) -> impl Iterator<Item = &str> {
        self.builders.iter().map(|(kind, _)| kind.as_str())
    }
}

impl fmt::Debug for ChatClients {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.kinds()).finish()
    }
}

/// Looks a name up: its addresses, or none when it does not resolve.
type Resolver<'a> = &'a dyn Fn(&str, u16) -> Vec<IpAddr>;

/// What `localhost` names: this machine, as RFC 6761 has it, without asking the system's
/// resolver (a blocking call, and one a hosts file or DNS answer could change).
fn system_resolver(_host: &str, _port: u16) -> Vec<IpAddr> {
    vec![
        IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
        IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
    ]
}

/// Whether `ip` is this machine: `127.0.0.0/8`, `::1`, or either inside an IPv4-mapped address.
fn is_loopback_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
    }
}

/// The host of `base_url` and the addresses to connect to, when the URL is plain `http(s)` with
/// no credentials and its host is this machine: every address it resolves to is loopback.
///
/// The URL is parsed, not split: `http://localhost:x@evil.com/` has the host `evil.com`, and a
/// URL with a user name or password is refused whatever its host. A literal address is checked
/// as it is. The only name looked up is `localhost` (or `*.localhost`, any case, with or
/// without a trailing dot); any other name is not this machine, with no lookup, whatever it
/// would resolve to (`127.0.0.1.nip.io` is somebody else's DNS).
fn loopback_addresses(base_url: &str, resolve: Resolver<'_>) -> Option<(String, Vec<SocketAddr>)> {
    let url = reqwest::Url::parse(base_url).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let port = url.port_or_known_default()?;
    let host = url.host_str()?.to_string();
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let ips: Vec<IpAddr> = match bare.parse::<IpAddr>() {
        Ok(ip) => vec![ip],
        Err(_) => {
            let name = bare.trim_end_matches('.').to_ascii_lowercase();
            if name != "localhost" && !name.ends_with(".localhost") {
                return None;
            }
            resolve(&name, port)
        }
    };
    if ips.is_empty() || !ips.iter().all(|ip| is_loopback_ip(*ip)) {
        return None;
    }
    Some((
        host,
        ips.into_iter()
            .map(|ip| SocketAddr::new(ip, port))
            .collect(),
    ))
}

/// A client that follows no redirect and uses no proxy.
fn no_redirect_client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_default()
}

/// The pinned client for `base_url` when it is this machine, built once per URL.
fn local_client(base_url: &str) -> Option<reqwest::Client> {
    static CACHE: Mutex<Option<HashMap<String, reqwest::Client>>> = Mutex::new(None);
    if let Some(client) = CACHE
        .lock()
        .ok()
        .and_then(|cache| cache.as_ref()?.get(base_url).cloned())
    {
        return Some(client);
    }
    let (host, addrs) = loopback_addresses(base_url, &system_resolver)?;
    let client = pinned_client(&host, &addrs)?;
    if let Ok(mut cache) = CACHE.lock() {
        cache
            .get_or_insert_with(HashMap::new)
            .insert(base_url.to_string(), client.clone());
    }
    Some(client)
}

/// A client that connects to `addrs` for `host` (no second lookup), uses no proxy and follows
/// no redirect, so a local server cannot send a request, or its text, on to another host.
fn pinned_client(host: &str, addrs: &[SocketAddr]) -> Option<reqwest::Client> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none());
    if bare.parse::<IpAddr>().is_err() {
        builder = builder.resolve_to_addrs(host, addrs);
    }
    builder.build().ok()
}

/// Whether `base_url` points at this machine, where a llama.cpp server may answer.
pub(crate) fn on_this_machine(base_url: &str) -> bool {
    loopback_addresses(base_url, &system_resolver).is_some()
}

/// [`on_this_machine`] with the addresses `resolve` gives.
#[cfg(test)]
fn is_loopback(base_url: &str, resolve: Resolver<'_>) -> bool {
    loopback_addresses(base_url, resolve).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn endpoint(base_url: &str) -> Endpoint {
        Endpoint {
            base_url: base_url.into(),
            api_key: None,
        }
    }

    fn lo(host: &str, _port: u16) -> Vec<IpAddr> {
        assert!(
            host == "localhost" || host.ends_with(".localhost"),
            "{host}"
        );
        vec!["127.0.0.1".parse().unwrap(), "::1".parse().unwrap()]
    }

    #[test]
    fn only_this_machine_counts_as_loopback() {
        for good in [
            "http://127.0.0.1:8080/v1",
            "http://127.1.2.3/v1",
            "http://localhost:1234/v1",
            "http://LOCALHOST:1234/v1",
            "http://localhost.:1234/v1",
            "http://[::1]:8080/v1",
            "http://[::ffff:127.0.0.1]:8080/v1",
            // The parser decodes the host, and the connection uses the same decoding.
            "http://%6c%6f%63%61%6c%68%6f%73%74:8080/v1",
            "http://2130706433:8080/v1",
            "http://0177.0.0.1:8080/v1",
            "http://0x7f.0.0.1:8080/v1",
        ] {
            assert!(is_loopback(good, &lo), "{good}");
        }
        for bad in [
            "https://openrouter.ai/api/v1",
            "http://192.168.1.4:8080/v1",
            "http://localhost:x@evil.com/v1",
            "http://localhost@evil.com/v1",
            "http://user:pw@127.0.0.1:8080/v1",
            "http://localhost.evil.com/v1",
            "http://127.0.0.1.nip.io/v1",
            "http://[::ffff:10.0.0.1]/v1",
            "http://[fe80::1%25eth0]:8080/v1",
            "http://0.0.0.0:8080/v1",
            "http://[::]:8080/v1",
            "http://[::127.0.0.1]:8080/v1",
            "ftp://127.0.0.1/v1",
            "not a url",
        ] {
            assert!(!is_loopback(bad, &lo), "{bad}");
        }
    }

    #[tokio::test]
    async fn a_vllm_count_is_the_servers_and_a_404_is_none() {
        let app = axum::Router::new().route(
            "/tokenize",
            axum::routing::post(
                |axum::Json(body): axum::Json<serde_json::Value>| async move {
                    assert_eq!(body["add_special_tokens"], false);
                    axum::Json(serde_json::json!({"count": 5, "tokens": [1, 2, 3, 4, 5]}))
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        let endpoint = Endpoint {
            base_url: base.clone(),
            api_key: None,
        };
        assert_eq!(vllm_token_count(&endpoint, "m", "text").await, Some(5));
        let missing = Endpoint {
            base_url: format!("{base}/nowhere/v1"),
            api_key: None,
        };
        assert_eq!(vllm_token_count(&missing, "m", "text").await, None);
    }

    #[test]
    fn a_local_name_counts_only_when_every_address_is_loopback() {
        let mixed = |_: &str, _: u16| -> Vec<IpAddr> {
            vec!["127.0.0.1".parse().unwrap(), "10.0.0.5".parse().unwrap()]
        };
        assert!(!is_loopback("http://localhost:1/v1", &mixed));
        assert!(!is_loopback("http://localhost:1/v1", &|_: &str, _: u16| {
            Vec::new()
        }));
    }

    #[test]
    fn an_arbitrary_name_is_never_looked_up() {
        let never = |host: &str, _: u16| -> Vec<IpAddr> { panic!("looked up {host}") };
        assert!(!is_loopback("http://127.0.0.1.nip.io/v1", &never));
        assert!(!is_loopback("https://openrouter.ai/v1", &never));
    }

    /// Serves one request: a redirect to `target`, and reports whether a second request came.
    async fn redirecting_to(target: String) -> u16 {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buffer = [0u8; 4096];
                let _ = socket.read(&mut buffer).await;
                let reply = format!(
                    "HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            }
        });
        port
    }

    #[tokio::test]
    async fn a_llamacpp_endpoint_does_not_follow_a_redirect() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use tokio::io::AsyncReadExt;
        let other = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let other_port = other.local_addr().unwrap().port();
        let hit = Arc::new(AtomicBool::new(false));
        let seen = hit.clone();
        tokio::spawn(async move {
            if let Ok((mut socket, _)) = other.accept().await {
                let mut buffer = [0u8; 64];
                let _ = socket.read(&mut buffer).await;
                seen.store(true, Ordering::SeqCst);
            }
        });
        let port = redirecting_to(format!("http://127.0.0.1:{other_port}/tokenize")).await;
        // Through the registered kind, with a shared client that would follow the redirect.
        let shared = reqwest::Client::new();
        let client = ChatClients::default()
            .build(
                "llamacpp",
                &shared,
                endpoint(&format!("http://127.0.0.1:{port}/v1")),
            )
            .unwrap();
        let counted = client.tokenizer().unwrap().count_tokens("secret").await;
        assert!(counted.is_err());
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!hit.load(Ordering::SeqCst), "the redirect was followed");
    }

    #[tokio::test]
    async fn a_local_endpoint_does_not_follow_a_redirect_to_another_host() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use tokio::io::AsyncReadExt;
        // The "other host": a second loopback listener standing for a non-local server.
        let other = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let other_port = other.local_addr().unwrap().port();
        let hit = Arc::new(AtomicBool::new(false));
        let seen = hit.clone();
        tokio::spawn(async move {
            if let Ok((mut socket, _)) = other.accept().await {
                let mut buffer = [0u8; 64];
                let _ = socket.read(&mut buffer).await;
                seen.store(true, Ordering::SeqCst);
            }
        });
        let port = redirecting_to(format!("http://127.0.0.1:{other_port}/tokenize")).await;
        let base = format!("http://localhost:{port}/v1");
        let (host, addrs) = loopback_addresses(&base, &lo).unwrap();
        let client = pinned_client(&host, &addrs).unwrap();
        let response = client
            .post(format!("http://localhost:{port}/tokenize"))
            .body("secret")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 302);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!hit.load(Ordering::SeqCst), "the redirect was followed");
    }

    /// The conversation after a call that made an image: the call, its result, and the image in
    /// a user message after the result.
    fn image_tool_result() -> Vec<imperium_api::ChatMessage> {
        use imperium_api::ChatMessage;
        let call = serde_json::from_value(serde_json::json!({
            "id": "c1", "function": {"name": "browser_screenshot", "arguments": "{}"}
        }))
        .unwrap();
        vec![
            ChatMessage::user("look at the page"),
            ChatMessage::Assistant {
                content: None,
                tool_calls: vec![call],
            },
            ChatMessage::Tool {
                tool_call_id: "c1".into(),
                content: "a screenshot".into(),
            },
            ChatMessage::User {
                content: "<tool-images>".into(),
                images: vec!["data:image/jpeg;base64,/9j/4AAQ".into()],
            },
        ]
    }

    #[track_caller]
    fn assert_image_follows_its_tool_result(body: &Value) {
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 4, "{body}");
        assert_eq!(messages[1]["tool_calls"][0]["id"], "c1");
        // The result is plain text, straight after the call it answers.
        assert_eq!(
            messages[2],
            serde_json::json!({"role": "tool", "tool_call_id": "c1", "content": "a screenshot"})
        );
        assert_eq!(
            messages[3],
            serde_json::json!({"role": "user", "content": [
                {"type": "text", "text": "<tool-images>"},
                {"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,/9j/4AAQ"}}
            ]})
        );
    }

    /// The body the client `build` makes sends for `messages`.
    async fn sent_by(
        build: impl Fn(Endpoint) -> Arc<dyn ChatClient>,
        messages: &[imperium_api::ChatMessage],
        slot: Option<u32>,
    ) -> Value {
        use axum::routing::post;
        let seen = Arc::new(Mutex::new(Value::Null));
        let kept = Arc::clone(&seen);
        let app = axum::Router::new().route(
            "/v1/chat/completions",
            post(move |axum::Json(body): axum::Json<Value>| {
                *kept.lock().unwrap() = body;
                async { ([("content-type", "text/event-stream")], "data: [DONE]\n\n") }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        let request = ChatRequest {
            model: "m",
            messages,
            tools: &[],
            slot,
            max_tokens: None,
            effort: None,
        };
        build(endpoint(&url))
            .stream(request, &mut |_: &str| {})
            .await
            .unwrap();
        Value::clone(&seen.lock().unwrap())
    }

    #[tokio::test]
    async fn an_openai_compatible_endpoint_is_sent_a_tools_image_after_its_result() {
        let build = |endpoint| -> Arc<dyn ChatClient> {
            Arc::new(OpenAiCompatible::new(reqwest::Client::new(), endpoint))
        };
        let body = sent_by(build, &image_tool_result(), None).await;
        assert_image_follows_its_tool_result(&body);
    }

    #[tokio::test]
    async fn a_local_llama_cpp_server_is_sent_a_tools_image_after_its_result() {
        let build = |endpoint| -> Arc<dyn ChatClient> {
            ChatClients::default()
                .build("llamacpp", &reqwest::Client::new(), endpoint)
                .unwrap()
        };
        let body = sent_by(build, &image_tool_result(), Some(2)).await;
        assert_eq!(body["id_slot"], 2);
        assert_image_follows_its_tool_result(&body);
    }

    /// Anthropic's endpoint is chosen by its address, so its body is built rather than sent.
    #[test]
    fn anthropics_endpoint_is_sent_a_tools_image_after_its_result() {
        use crate::chat::{ReasoningStyle, ReplyLimit, request_body};
        let messages = image_tool_result();
        let style = ReasoningStyle::for_base_url("https://api.anthropic.com/v1");
        assert_eq!(style, ReasoningStyle::AnthropicThinking);
        let body = request_body(
            ChatRequest {
                model: "claude",
                messages: &messages,
                tools: &[],
                slot: None,
                max_tokens: None,
                effort: Some(imperium_api::Effort::Medium),
            },
            style,
            ReplyLimit::Most,
        );
        assert!(body["thinking"].is_object(), "{body}");
        assert_image_follows_its_tool_result(&body);
    }

    #[test]
    fn clients_offer_a_tokenizer_only_where_llama_cpp_may_answer() {
        let clients = ChatClients::default();
        let http = reqwest::Client::new();
        let build = |kind: &str, url: &str| clients.build(kind, &http, endpoint(url)).unwrap();
        assert!(
            build("openai", "https://openrouter.ai/api/v1")
                .tokenizer()
                .is_none()
        );
        // A host is the part after any user info: this one is evil.com, not this machine.
        assert!(
            build("openai", "http://localhost:x@evil.com/v1")
                .tokenizer()
                .is_none()
        );
        let local = build("openai", "http://127.0.0.1:8080/v1");
        assert_eq!(local.tokenizer().unwrap().server(), "http://127.0.0.1:8080");
        assert!(
            build("llamacpp", "http://gpu-box:8080/v1")
                .tokenizer()
                .is_some()
        );
        assert!(
            clients
                .build("unheard-of", &http, endpoint("https://x"))
                .is_none()
        );
        assert_eq!(
            format!("{clients:?}"),
            r#"["openai", "llamacpp", "imperium", "anthropic"]"#
        );
    }

    #[test]
    fn a_registry_of_one_client_builds_no_built_in_one() {
        let clients = ChatClients::only("own", |_, endpoint| {
            Arc::new(AnthropicMessages::new(endpoint))
        });
        let http = reqwest::Client::new();
        let build = |kind: &str| clients.build(kind, &http, endpoint("https://x"));
        assert!(build("own").is_some());
        for kind in ["openai", "llamacpp", "imperium", "anthropic"] {
            assert!(build(kind).is_none(), "{kind}");
        }
    }
}

#[cfg(test)]
mod routing_tests {
    use super::*;

    #[test]
    fn only_anthropics_own_host_and_the_anthropic_kind_use_the_messages_api() {
        assert!(uses_messages_api("openai", "https://api.anthropic.com/v1"));
        assert!(uses_messages_api("openai", "https://API.Anthropic.com/v1/"));
        assert!(uses_messages_api("anthropic", "http://127.0.0.1:8/v1"));
        assert!(!uses_messages_api(
            "openai",
            "https://anthropic.com.example/v1"
        ));
        assert!(!uses_messages_api("openai", "https://openrouter.ai/api/v1"));
        assert!(!uses_messages_api(
            "llamacpp",
            "https://api.anthropic.com/v1"
        ));
    }

    #[test]
    fn the_default_kind_builds_the_messages_client_for_an_anthropic_host() {
        let clients = ChatClients::default();
        let support = |base_url: &str| {
            let endpoint = Endpoint {
                base_url: base_url.into(),
                api_key: None,
            };
            clients
                .build(DEFAULT_KIND, &reqwest::Client::new(), endpoint)
                .expect("registered")
                .seam_support()
        };
        // The Messages client sends no temperature; the Chat Completions one does.
        assert!(!support("https://api.anthropic.com/v1").temperature);
        assert!(support("https://api.openai.com/v1").temperature);
    }
}
