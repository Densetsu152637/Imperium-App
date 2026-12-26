use super::*;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct EndpointSettings {
    /// Base URL ending before `/chat/completions`, for example `https://openrouter.ai/api/v1`.
    /// Required, except on the `imperium` endpoint, which defaults to the built-in Imperium Cloud
    /// host (and sends its key to no other).
    #[serde(default)]
    pub base_url: String,
    /// Keychain secret holding the API key, written as `api_key = { secret = "name" }`.
    #[serde(default)]
    pub api_key: Option<SecretRef>,
    /// Prices per model id, for cost accounting. Models without prices report no cost.
    #[serde(default)]
    pub pricing: BTreeMap<String, Pricing>,
    /// The API the endpoint speaks, naming its model client: `openai` (OpenAI-compatible Chat
    /// Completions, the default), `llamacpp` (the same, with llama.cpp's tokenizer) or
    /// `imperium` (the Imperium Cloud gateway, only as the endpoint `imperium`).
    #[serde(default = "default_endpoint_kind")]
    pub kind: String,
    /// Whether the provider runs tools by itself (a hosted web search, code execution) for this
    /// endpoint's models. Unset is not known, which counts as yes; a model-table row's own
    /// `provider_tools` goes before it (see [`ProviderTools`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_tools: Option<bool>,
}

fn default_endpoint_kind() -> String {
    "openai".into()
}

/// Where the user's configuration says whether providers run tools by themselves, which no
/// permission of a session would decide.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderTools {
    /// By model spec (`<endpoint>:<model>`), from the model table.
    pub models: BTreeMap<String, bool>,
    /// By endpoint id.
    pub endpoints: BTreeMap<String, bool>,
}

impl ProviderTools {
    /// What the model table and the endpoints say. Of two rows for one model, the one that says
    /// there are some counts.
    #[must_use]
    pub fn of(
        catalog: &[CatalogEntry],
        endpoints: &BTreeMap<String, EndpointSettings>,
    ) -> ProviderTools {
        let mut said = ProviderTools::default();
        for row in catalog {
            if let Some(some) = row.provider_tools {
                *said.models.entry(row.spec.clone()).or_default() |= some;
            }
        }
        for (id, endpoint) in endpoints {
            if let Some(some) = endpoint.provider_tools {
                said.endpoints.insert(id.clone(), some);
            }
        }
        said
    }

    /// Whether the user said that the provider of `spec` runs no tools by itself: on the model's
    /// row, else on its endpoint. What nobody said is no.
    #[must_use]
    pub fn ruled_out(&self, spec: &str) -> bool {
        let endpoint = || self.endpoints.get(spec.split_once(':')?.0);
        self.models.get(spec).or_else(endpoint) == Some(&false)
    }
}

/// A reference to a keychain secret by name. A configuration file's reference is read by the
/// name's form alone, so one naming one of Imperium's own secrets still loads, to be left out with
/// a warning ([`Settings::drop_foreign_secret_references`]) rather than stop the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct SecretRef {
    #[serde(deserialize_with = "crate::secrets::deserialize_stored")]
    pub secret: SecretName,
}
