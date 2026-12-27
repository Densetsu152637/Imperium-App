//! The model runtime: how one model call reaches its model, whoever makes it.
//!
//! [`ModelRuntime`] picks a backend from the [`ResolvedModel`] and hands back a [`CallTicket`]:
//!
//! - local (`ResolvedModel::local`): a lease on the supervised llama.cpp runtime
//!   ([`LocalModels::acquire_with`]), taken per call, which queues, loads or swaps the model as
//!   needed and reserves its KV room; the client is built on the lease's URL;
//! - endpoint: the configured endpoint and client kind, with no lease.
//!
//! The native loop makes its calls through it; it also owns what comes after a call (the
//! telemetry event and measured speed, the booking of a charged failure) and the lease-free
//! questions about a model (its seam support, window and token counts).

mod endpoint;
mod estimate;
mod holders;
mod local;
mod recovery;
mod telemetry;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use imperium_api::{LocalLease, LocalModels, Priority, Usage};
use imperium_models::{ChatClient, ChatClients, ModelError, SeamSupport};
use imperium_protocol::session::SessionEvent;

use crate::ResolvedModel;

/// Whether `model` is served by the configured vLLM endpoint, whose tokenizer route differs.
fn is_vllm(model: &ResolvedModel) -> bool {
    model
        .spec
        .split_once(':')
        .is_some_and(|(endpoint, _)| endpoint == imperium_config::VLLM_ENDPOINT)
}

pub(crate) use estimate::{content_tokens, message_tokens, prompt_tokens, text_tokens, whole};
pub(crate) use holders::{Held, Route, TurnHolders};
#[cfg(test)]
use telemetry::generation_speed;
pub(crate) use telemetry::{currency_of, millis, token_usage};

/// What one model call asks of the runtime.
pub(crate) struct CallSpec<'a> {
    /// The model to call.
    pub model: &'a ResolvedModel,
    /// The caller's name to a local model; the runtime keys slots and cached prompts by it.
    pub holder: &'a str,
    /// The call's estimated prompt, for a local model's reservation; `None` reserves the whole
    /// context (a summary or a measurement outside the turn loop).
    pub prompt_tokens: Option<u32>,
    /// Reserve the whole context and send no `max_tokens`: the retry of a reply that a
    /// reservation cut short.
    pub uncapped: bool,
    /// Tokens to reserve beyond the model's reply cap, for a call that may think for long.
    pub extra_reply: u32,
    /// The estimated prompt of a call that reserves the whole context (`prompt_tokens` is
    /// `None`), for a model whose KV pool grows ([`LocalModels::pool_grows`]).
    pub expected_prompt: Option<u32>,
    /// Where the call ranks in a local model's queue.
    pub priority: Priority,
    /// The agent id events about the call carry.
    pub agent: &'a str,
}

/// Why a call could not get its client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CallError(pub(crate) String);

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<CallError> for String {
    fn from(error: CallError) -> String {
        error.0
    }
}

/// The right to make one model call: its client, and for a local model the slot it holds.
/// Dropping the ticket frees the slot, so a caller holds it for the one request and no longer.
pub(crate) struct CallTicket {
    /// The client that makes the call.
    pub client: Arc<dyn ChatClient>,
    lease: Option<LocalLease>,
}

impl CallTicket {
    /// The server slot the call is pinned to, for a local model that addresses slots.
    pub(crate) fn slot(&self) -> Option<u32> {
        self.lease.as_ref().and_then(|lease| lease.slot)
    }

    /// The reply room the reservation left (`max_tokens` to send), `None` when uncapped.
    pub(crate) fn max_tokens(&self) -> Option<u32> {
        self.lease.as_ref().and_then(|lease| lease.max_tokens)
    }

    /// Whether the lease reserved less reply room than the request's own cap `asked`: the call
    /// then has to be opened again uncapped before anything is sent.
    pub(crate) fn reservation_short(&self, asked: Option<u64>) -> bool {
        matches!((self.max_tokens(), asked), (Some(room), Some(asked)) if u64::from(room) < asked)
    }

    /// How long the call waited for a slot or room; `None` for an endpoint, which has no queue.
    pub(crate) fn queue_wait(&self) -> Option<Duration> {
        self.lease.as_ref().map(|lease| lease.waited)
    }
}

/// Makes the session's model calls: local ones through the supervised runtime, the rest to their
/// endpoints.
pub struct ModelRuntime {
    /// The session's budgets, for the hard caps every Imperium Cloud call is held against.
    gate: Option<Arc<dyn crate::BudgetGate>>,
    clients: ChatClients,
    http: reqwest::Client,
    /// How calls to models not on this computer are filtered and recorded.
    hosted: Arc<crate::hosted::Hosted>,
    local: Option<Arc<dyn LocalModels>>,
    /// The session's cap on one model's concurrent Ratio calls, made when a turn first uses
    /// the model.
    caps: Mutex<std::collections::HashMap<String, Arc<tokio::sync::Semaphore>>>,
    /// The holders of Ratio turns' pools, whose saved slots go when the session ends.
    pooled: Mutex<std::collections::BTreeSet<String>>,
    /// The model and window each agent last planned with on a model whose KV pool grows, so a
    /// window that really changed is told once.
    windows: Mutex<std::collections::HashMap<String, (String, u64)>>,
}

impl ModelRuntime {
    /// Holds the calls this runtime opens against `gate`'s hard caps.
    #[must_use]
    pub fn gated(mut self, gate: Option<Arc<dyn crate::BudgetGate>>) -> Self {
        self.gate = gate;
        self
    }

    /// Filters and records the calls to hosted models with `hosted`.
    #[must_use]
    pub(crate) fn hosted(mut self, hosted: Arc<crate::hosted::Hosted>) -> Self {
        self.hosted = hosted;
        self
    }

    /// A runtime that builds clients with `clients` over `http`, and runs local models on
    /// `local` (none: a local model's call fails).
    pub fn new(
        clients: ChatClients,
        http: reqwest::Client,
        local: Option<Arc<dyn LocalModels>>,
    ) -> Self {
        ModelRuntime {
            gate: None,
            hosted: Arc::default(),
            clients,
            http,
            local,
            caps: Mutex::default(),
            pooled: Mutex::default(),
            windows: Mutex::default(),
        }
    }

    /// The pool's placement, where this daemon has a pool.
    pub(crate) fn placer(&self) -> Option<&Arc<dyn imperium_models::PoolPlacer>> {
        self.clients.placer()
    }

    /// Where to send one call and the slot to hold while it runs. For a local model it waits for
    /// a slot when every one is busy, and loads the model first if it is not loaded; `emit`
    /// hears why it waits. Dropping the future withdraws the request.
    pub(crate) async fn open(
        &self,
        spec: CallSpec<'_>,
        emit: &(dyn Fn(SessionEvent) + Send + Sync),
    ) -> Result<CallTicket, CallError> {
        let model = spec.model;
        if !model.local {
            let client = endpoint::client(
                &self.clients,
                &self.http,
                &model.kind,
                model.endpoint.clone(),
            )
            .map_err(|error| {
                if model.kind.starts_with("pool") {
                    CallError(format!("`{}`: not available in this build", model.spec))
                } else {
                    error
                }
            })?;
            if let Some(message) = client.first_use_notice() {
                emit(SessionEvent::Notice { message });
            }
            // Every call of a session gets its client here, so none can skip the filter or
            // the hold.
            let client = crate::hosted::filtered(client, &model.spec, Arc::clone(&self.hosted));
            let client = crate::capped::capped(client, self.gate.as_ref(), &model.spec);
            return Ok(CallTicket {
                client,
                lease: None,
            });
        }
        let local = self.local.as_deref().ok_or_else(|| {
            CallError("local models are not available: no llama.cpp runtime is configured".into())
        })?;
        let lease = local::acquire(local, &spec, emit).await?;
        let endpoint = imperium_models::Endpoint {
            base_url: lease.base_url.clone(),
            api_key: None,
        };
        let client = endpoint::client(&self.clients, &self.http, &model.kind, endpoint)?;
        let client = recovery::observe(client, lease.failure_reporter.clone());
        Ok(CallTicket {
            client,
            lease: Some(lease),
        })
    }

    /// The holders of `agent_holder`'s turn on `model`, when it runs on the local runtime; see
    /// [`TurnHolders`]; `own` is whether it is the agent's own model. The session's cap on the model's concurrent calls is `k = max(1,
    /// slots / 2)`, and the pool has `k` holders; `k` is 1 while the runtime cannot say how many
    /// slots the model has.
    pub(crate) fn turn(
        &self,
        model: &ResolvedModel,
        agent_holder: &str,
        own: bool,
    ) -> Option<Arc<TurnHolders>> {
        if !model.local {
            return None;
        }
        let local = Arc::clone(self.local.as_ref()?);
        let k = local
            .slots(&model.model)
            .map_or(1, |slots| (slots / 2).max(1)) as usize;
        let cap = Arc::clone(
            self.caps
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entry(model.model.clone())
                .or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(k))),
        );
        // The agent's own model is called under the agent's own holder, attached for the turn.
        // Another model (an alias) gets holders named after it, attached at its first call: the
        // runtime keeps one model per holder name, so sharing the agent's would re-point the
        // agent's mid-turn claim at the other model.
        let (base, attach_main) = if own {
            (agent_holder.to_owned(), true)
        } else {
            (format!("{agent_holder}/{}", model.model), false)
        };
        let turn = TurnHolders::new(
            local,
            &model.model,
            &base,
            attach_main,
            k,
            cap,
            holders::IDLE_STEP_ASIDE,
        );
        self.pooled
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(turn.pooled_names());
        Some(turn)
    }

    /// Drops the saved slots of every pool holder a Ratio turn used. Subagents can be resumed
    /// after they finish, so a pool lives until the session ends; saved slots are bounded by the
    /// runtime's cache and trimmed oldest first, which this spares them from.
    pub(crate) fn drop_saved_pools(&self) {
        let Some(local) = self.local.as_deref() else {
            return;
        };
        let names = std::mem::take(
            &mut *self
                .pooled
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for name in names {
            local.drop_saved(&name);
        }
    }

    /// Notes that `agent` plans its next call to `model` with a window of `window` tokens;
    /// returns the window it planned with before when that was another one on the same model.
    pub(crate) fn window_was(
        &self,
        agent: &str,
        model: &ResolvedModel,
        window: u64,
    ) -> Option<u64> {
        let before = self
            .windows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(agent.to_owned(), (model.model.clone(), window));
        before
            .filter(|(id, was)| *id == model.model && *was != window)
            .map(|(_, was)| was)
    }

    /// Whether a local `model` can be called at all: the runtime is there and knows the model.
    pub(crate) fn local_available(&self, model: &ResolvedModel) -> Result<(), String> {
        let Some(local) = self.local.as_deref() else {
            return Err("no llama.cpp runtime is configured".to_owned());
        };
        if local.has_model(&model.model) {
            Ok(())
        } else {
            Err(format!(
                "the local model {} is not installed on this machine",
                model.model
            ))
        }
    }

    /// The `ModelCallCompleted` event for a finished call to `model`, with the measured speed
    /// recorded for a local model.
    pub(crate) fn completed(
        &self,
        model: &ResolvedModel,
        usage: &Usage,
        started: Instant,
        first_token: Option<Instant>,
        queue_wait: Option<Duration>,
    ) -> SessionEvent {
        telemetry::completed(
            self.local.as_deref(),
            model,
            usage,
            started,
            first_token,
            queue_wait,
        )
    }

    /// The events that book what the gateway charged for a call to `spec` that failed anyway.
    /// Empty for a failure that carried no charge.
    pub(crate) fn failed(&self, spec: &str, error: &ModelError) -> Vec<SessionEvent> {
        telemetry::failed(spec, error)
    }

    /// What the model's client does with a request seam, known from its kind alone: no lease is
    /// taken and nothing is loaded.
    pub(crate) fn seam_support(&self, model: &ResolvedModel) -> SeamSupport {
        endpoint::client(
            &self.clients,
            &self.http,
            &model.kind,
            model.endpoint.clone(),
        )
        .map(|client| client.seam_support())
        .unwrap_or_default()
    }

    /// The window to plan `model`'s calls with. A hosted model's is the table's; a local
    /// model's is the one its launch settings plan (nothing is loaded and no slot is taken);
    /// `hosted_reported` is what a hosted endpoint's server said, for a model with no table
    /// value; the default when none is known.
    pub(crate) fn window(&self, model: &ResolvedModel, hosted_reported: Option<u64>) -> u64 {
        let reported = if model.local {
            self.local
                .as_deref()
                .and_then(|local| local.planned_context(&model.model))
        } else {
            hosted_reported
        };
        effective_window(model.context_window, model.local, reported)
    }

    /// The tokens an endpoint model's own tokenizer counts in `text`; `None` for a local model
    /// (counting would take a slot, so callers estimate) and for an endpoint with no tokenizer.
    pub(crate) async fn count_tokens(&self, model: &ResolvedModel, text: &str) -> Option<u64> {
        if model.local {
            return None;
        }
        let client = self.endpoint_client(model).ok()?;
        client.tokenizer()?.count_tokens(text).await.ok()
    }

    /// The tokens `model`'s server reads for `messages` (OpenAI wire shapes), images included;
    /// `Ok(None)` where it has no such count, never an estimate. A local model's server has to
    /// be running to say, so this takes a slot for the request, loading the model if needed.
    pub(crate) async fn input_tokens(
        &self,
        spec: CallSpec<'_>,
        messages: &serde_json::Value,
        emit: &(dyn Fn(SessionEvent) + Send + Sync),
    ) -> Result<Option<u64>, CallError> {
        let model = spec.model;
        let (client, _lease) = if model.local {
            let local = self.local.as_deref().ok_or_else(|| {
                CallError(
                    "local models are not available: no llama.cpp runtime is configured".into(),
                )
            })?;
            let lease = local::acquire(local, &spec, emit).await?;
            let endpoint = imperium_models::Endpoint {
                base_url: lease.base_url.clone(),
                api_key: None,
            };
            let client = endpoint::client(&self.clients, &self.http, &model.kind, endpoint)?;
            (client, Some(lease))
        } else {
            (self.endpoint_client(model)?, None)
        };
        let Some(tokenizer) = client.tokenizer() else {
            return Ok(None);
        };
        Ok(tokenizer.input_tokens(messages).await.ok())
    }

    /// The tokens `model`'s chat template renders for `messages` (OpenAI wire shapes) and its
    /// tokenizer counts; `None` where either is missing. Never takes a slot or loads a model.
    pub(crate) async fn template_tokens(
        &self,
        model: &ResolvedModel,
        messages: &serde_json::Value,
    ) -> Option<u64> {
        if model.local || is_vllm(model) {
            return None;
        }
        let client = self.endpoint_client(model).ok()?;
        client
            .tokenizer()?
            .template_tokens(messages, &[])
            .await
            .ok()
    }

    /// A client for `model`'s endpoint with no lease, to ask a hosted server about itself.
    pub(crate) fn endpoint_client(
        &self,
        model: &ResolvedModel,
    ) -> Result<Arc<dyn ChatClient>, CallError> {
        let client = endpoint::client(
            &self.clients,
            &self.http,
            &model.kind,
            model.endpoint.clone(),
        )?;
        if model.local {
            return Ok(client);
        }
        let hosted = Arc::clone(&self.hosted);
        Ok(crate::hosted::filtered(client, &model.spec, hosted))
    }

    /// The most tokens one reply of a local `model` may generate; `None` for an endpoint and for
    /// a model whose replies are not capped.
    pub(crate) fn reply_cap(&self, model: &ResolvedModel) -> Option<u64> {
        self.local_for(model)?.reply_cap(&model.model)
    }

    /// The most tokens a local `model` may think in one call at medium effort; `None` for an
    /// endpoint and when thinking is not limited.
    pub(crate) fn thinking_allowance(&self, model: &ResolvedModel) -> Option<u32> {
        self.local_for(model)?.thinking_allowance(&model.model)
    }

    /// Whether `model` can reason, so an effort means something to it.
    pub(crate) fn reasons(&self, model: &ResolvedModel) -> bool {
        model.reasons(self.local.as_deref())
    }

    /// The local runtime, when `model` runs on it.
    pub(crate) fn local_for(&self, model: &ResolvedModel) -> Option<&dyn LocalModels> {
        self.local.as_deref().filter(|_| model.local)
    }
}

/// The window to plan with when no model says: the least a model is assumed to read.
pub(crate) const DEFAULT_WINDOW_TOKENS: u64 = 32_768;

/// The window to plan with: a hosted model's table value, else what its server reported; a
/// local model's [`local_first_window`]; the default when nothing is known.
pub(crate) fn effective_window(table: Option<u64>, local: bool, reported: Option<u64>) -> u64 {
    let known = if local {
        local_first_window(table, reported)
    } else {
        table.or(reported)
    };
    known.unwrap_or(DEFAULT_WINDOW_TOKENS)
}

/// The one window rule for a local model: the one it is served or planned with (`planned`), or
/// the table's `table` when that is smaller (the user's own limit). A table value larger than
/// what the server holds is not believed: compaction and guarding would plan past the real
/// limit. Compaction (an agent's known window) and input and result guarding
/// ([`Runtime::window`]) both use it.
pub(crate) fn local_first_window(table: Option<u64>, planned: Option<u64>) -> Option<u64> {
    match (table, planned) {
        (Some(table), Some(planned)) => Some(table.min(planned)),
        (table, planned) => planned.or(table),
    }
}

#[cfg(test)]
mod tests;
