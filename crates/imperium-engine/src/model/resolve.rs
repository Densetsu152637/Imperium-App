use super::*;
#[cfg(feature = "pool")]
use imperium_config::PoolCountsAsLocal;
#[cfg(feature = "pool")]
use imperium_protocol::methods::PoolPath;

/// A model chosen for a session: where to call it, its id, and its prices.
#[derive(Debug, Clone)]
pub struct ResolvedModel {
    /// The `<endpoint>:<model>` spec it was resolved from.
    pub spec: String,
    pub endpoint: Endpoint,
    pub model: String,
    pub pricing: Option<Pricing>,
    /// Served by the supervised llama.cpp runtime: `model` is the local model id, and the
    /// endpoint is filled in when the agent takes a slot on it.
    pub local: bool,
    /// Tokens the model reads per request, from the model table's `context_window`. A local
    /// model's server reports its own, which takes precedence.
    pub context_window: Option<u64>,
    /// The endpoint's `kind`, naming the client that calls it (see
    /// [`ChatClients`](imperium_models::ChatClients)).
    pub kind: String,
    /// Whether the model can reason, so calls carry the session's effort: the model table row's
    /// `reasoning` setting or tags, else (hosted models) whether its name is a known reasoning
    /// model. `None` for a local model nothing configured: its runtime decides from the chat
    /// template (see [`ResolvedModel::reasons`]).
    pub reasoning: Option<bool>,
}

impl ResolvedModel {
    /// Whether its calls stay on the user's own computers: a local model, also one whose calls
    /// were placed on a pool worker. What ran on it is held to the rules for local work.
    pub(crate) fn on_own_computers(&self) -> bool {
        self.local || self.kind.starts_with("pool")
    }

    /// Whether the model can reason: [`ResolvedModel::reasoning`], else the local runtime's
    /// answer from the model's chat template, else its name.
    pub fn reasons(&self, local: Option<&dyn LocalModels>) -> bool {
        self.reasoning
            .or_else(|| {
                self.local
                    .then_some(local)
                    .flatten()
                    .and_then(|local| local.reasons(&self.model))
            })
            .unwrap_or_else(|| imperium_api::reasoning_by_name(&self.model))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("no model given and models.default is not set")]
    NoDefault,
    /// `models.default` names a local model the server in use cannot run: the setting is kept and
    /// skipped, as if unset, until it can.
    #[error(
        "the default model {0} cannot run: it {1}. Your setting is kept; name another model for \
         this session"
    )]
    UnsupportedDefault(String, String),
    #[error("model {0:?} must be written as <endpoint>:<model>")]
    BadSpec(String),
    #[error(
        "{0} is turned off (\"Use this model\" in Settings → Models); turn it on or pick another model"
    )]
    Disabled(String),
    #[error("endpoint {0:?} is not configured under [endpoints]")]
    UnknownEndpoint(String),
    #[error("secret {0:?} for endpoint {1:?} is not in the keychain; run: imperium secret set {0}")]
    MissingSecret(String, String),
    /// The `imperium` endpoint has no key yet: its key comes from signing in to Imperium Cloud,
    /// never from `imperium secret set`.
    #[error("not signed in to Imperium Cloud, so imperium: models cannot be called; sign in first")]
    NotSignedIn,
    /// The endpoint may not hold the key it names, or its `base_url` is not the host that key
    /// belongs to (see `imperium_config::endpoint_key_secret`); nothing is sent.
    #[error("{0}")]
    EndpointRefused(String),
    #[error(transparent)]
    Secret(#[from] SecretError),
}

/// A model that runs on this machine (a `llamacpp`, `vllm` or `cursus` spec), which needs no
/// endpoint entry or key. The runtime reads an unset reasoning from the model's chat template.
pub(crate) fn local_model(
    spec: &str,
    context_window: Option<u64>,
    reasoning: Option<bool>,
) -> ResolvedModel {
    let (endpoint_id, model) = spec.split_once(':').unwrap_or((spec, ""));
    ResolvedModel {
        spec: spec.to_string(),
        endpoint: Endpoint {
            base_url: String::new(),
            api_key: None,
        },
        model: model.to_string(),
        pricing: None,
        local: true,
        context_window,
        reasoning,
        // llama.cpp offers its tokenizer; vLLM is reached as any OpenAI-compatible server.
        kind: if endpoint_id == LLAMACPP_ENDPOINT {
            "llamacpp"
        } else {
            imperium_models::DEFAULT_KIND
        }
        .into(),
    }
}

/// Whether a conversation confined to local models may use a pool worker reached over `path`:
/// only on the user's own network, and only when the user said so.
#[cfg(feature = "pool")]
pub fn pool_counts_as_local(setting: PoolCountsAsLocal, path: PoolPath) -> bool {
    setting == PoolCountsAsLocal::Lan && path == PoolPath::Lan
}

#[cfg(feature = "pool")]
fn pool_model(settings: &Settings, spec: &str, rest: &str) -> Result<ResolvedModel, ModelError> {
    let (worker, model) = rest
        .split_once('/')
        .filter(|(worker, model)| !worker.is_empty() && !model.is_empty())
        .ok_or_else(|| ModelError::BadSpec(spec.to_string()))?;
    // Every pool channel is on the local network: there is no relay.
    let local = pool_counts_as_local(settings.pool.counts_as_local, PoolPath::Lan);
    Ok(ResolvedModel {
        spec: spec.to_string(),
        endpoint: Endpoint {
            // The pool's client reads the worker here; nothing is sent to it as an address.
            base_url: worker.to_string(),
            api_key: None,
        },
        model: model.to_string(),
        pricing: None,
        local: false,
        context_window: None,
        kind: if local { "pool-local" } else { "pool" }.to_string(),
        reasoning: Some(imperium_api::reasoning_by_name(model)),
    })
}

/// Resolves a `<endpoint>:<model>` spec (or `models.default`) against the configured
/// endpoints, loading the endpoint's API key with `load_secret`.
pub fn resolve_model(
    settings: &Settings,
    requested: Option<&str>,
    load_secret: impl Fn(&SecretName) -> Result<Option<String>, SecretError>,
) -> Result<ResolvedModel, ModelError> {
    let spec = requested
        .or(settings.models.default.as_deref())
        .ok_or(ModelError::NoDefault)?;
    // A session saved under the names Cursus had before opens as what they are now.
    let renamed = imperium_policy::old_runtime::renamed_spec(spec);
    let spec = renamed.as_deref().unwrap_or(spec);
    // `pool/<worker>/<model>`: a model call a paired computer runs.
    #[cfg(feature = "pool")]
    if let Some(rest) = spec.strip_prefix("pool/") {
        return pool_model(settings, spec, rest);
    }
    let (endpoint_id, model) = spec
        .split_once(':')
        .filter(|(endpoint, model)| !endpoint.is_empty() && !model.is_empty())
        .ok_or_else(|| ModelError::BadSpec(spec.to_string()))?;
    let row = settings
        .models
        .catalog
        .iter()
        .find(|entry| entry.spec == spec);
    let context_window = row.and_then(|entry| entry.context_window).map(u64::from);
    let reasoning = row.and_then(imperium_config::CatalogEntry::reasoning_setting);
    if imperium_config::is_local_endpoint(endpoint_id) {
        return Ok(local_model(spec, context_window, reasoning));
    }
    let endpoint = settings
        .endpoints
        .get(endpoint_id)
        .ok_or_else(|| ModelError::UnknownEndpoint(endpoint_id.to_string()))?;
    // The one check every consumer of `[endpoints]` makes before it loads a key: an endpoint
    // never holds another's key, and the Imperium Cloud key only goes to the Imperium host.
    let key_secret = imperium_config::endpoint_key_secret(endpoint_id, endpoint)
        .map_err(ModelError::EndpointRefused)?;
    let imperium = imperium_config::is_imperium_kind(endpoint);
    let api_key = match &key_secret {
        Some(name) => Some(load_secret(name)?.ok_or_else(|| {
            if imperium {
                ModelError::NotSignedIn
            } else {
                ModelError::MissingSecret(name.to_string(), endpoint_id.to_string())
            }
        })?),
        None => None,
    };
    let base_url = if imperium && endpoint.base_url.trim().is_empty() {
        imperium_api::cloud_host::default_base_url()
    } else {
        endpoint.base_url.clone()
    };
    Ok(ResolvedModel {
        spec: spec.to_string(),
        endpoint: Endpoint { base_url, api_key },
        model: model.to_string(),
        // The gateway's charge is the cost: a local price for an `imperium` row is ignored.
        pricing: if imperium {
            None
        } else {
            let priced = endpoint.pricing.get(model).copied();
            if imperium_models::uses_messages_api(&endpoint.kind, &endpoint.base_url) {
                // Cache writes and reads have their own prices there.
                priced.map(|pricing| imperium_models::anthropic_cache_pricing(model, pricing))
            } else {
                priced
            }
        },
        local: false,
        context_window,
        kind: endpoint.kind.clone(),
        reasoning: Some(reasoning.unwrap_or_else(|| imperium_api::reasoning_by_name(model))),
    })
}

#[cfg(all(test, feature = "pool"))]
mod pool_tests {
    use super::*;

    #[test]
    fn a_confined_conversation_uses_a_pool_worker_only_on_the_lan_when_allowed() {
        use PoolCountsAsLocal::{Lan, Never};
        assert!(pool_counts_as_local(Lan, PoolPath::Lan));
        assert!(!pool_counts_as_local(Lan, PoolPath::Relay));
        assert!(!pool_counts_as_local(Lan, PoolPath::Unknown));
        assert!(!pool_counts_as_local(Never, PoolPath::Lan));
    }
}

#[cfg(test)]
mod own_computers {
    use super::*;

    #[test]
    fn a_model_placed_on_a_pool_worker_is_held_to_the_rules_for_local_work() {
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let mut model = pool_model(&settings, "pool/w/m", "w/m").expect("a pool spec");
        model.local = false;
        assert!(model.on_own_computers());
        model.kind = "openai".into();
        assert!(!model.on_own_computers());
    }
}

#[cfg(test)]
mod renamed_spec_tests {
    use super::*;

    #[test]
    fn a_session_saved_under_the_earlier_prefix_opens_as_cursus() {
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let saved = format!("{}x", imperium_policy::old_runtime::PREFIX);
        let model = resolve_model(&settings, Some(&saved), |_| Ok(None)).unwrap();
        assert_eq!(model.spec, "cursus:x");
        assert_eq!(model.model, "x");
        assert!(model.local);
    }
}
