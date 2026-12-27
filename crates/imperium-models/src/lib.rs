//! Clients for model endpoints. Most sources speak the OpenAI-compatible Chat Completions API,
//! so one streaming client covers hosted endpoints, llama.cpp, vLLM, Ollama, and LM Studio. The
//! agent loop reaches it through the [`ChatClient`] trait, built by endpoint kind from
//! [`ChatClients`], so clients for other APIs can be added, as [`AnthropicMessages`] is.

#![warn(unreachable_pub)]

mod anthropic;
mod chat;
mod client;
pub mod embed;
mod imperium;
pub mod llamacpp;
mod seam;
mod sse;

pub use anthropic::{AnthropicMessages, anthropic_cache_pricing, claude_thinks_unasked};
pub use chat::{
    ChatRequest, CloudFailure, CloudFailureKind, Completion, Endpoint, ModelError, RawRequest,
    ReasoningStyle, SeamWire, StreamDelta, StreamFailure, stream_chat, stream_chat_deltas,
    stream_chat_seam, stream_chat_with, stream_completion, stream_failure,
};
pub use client::{
    ChatClient, ChatClientBuilder, ChatClients, ChatFuture, DEFAULT_KIND, LlamaCpp, LostTask,
    OpenAiCompatible, PlaceAsk, Placed, PoolPlacer, RemoteAsk, RemoteEvent, RemoteFuture,
    RemoteOffer, RemoteTask, SeamFuture, TokenFuture, Tokenizer, uses_messages_api,
};
pub use client::{is_this_machine, vllm_token_count};
pub use imperium::{ImperiumClient, ImperiumOptions, new_request_id};
pub use seam::{
    Applied, Enforced, RequestSeam, SamplingFields, SeamCompletion, SeamSupport, TokenLogprob,
    ToolChoice, takes_temperature,
};
pub use sse::DataLines;
