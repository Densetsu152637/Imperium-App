//! Which models the API serves. Every local model the runtime found is served; a hosted model
//! (anything reached over an endpoint, which spends the user's keys and money) only when its
//! spec is listed in `api.openai_compatible.expose` and is a row of the model table.

use imperium_config::{Settings, VLLM_ENDPOINT};

use crate::DaemonState;

/// A model the API serves, or could serve once its owner opts in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Candidate {
    /// The model's Imperium spec, `<endpoint>:<model>`: the id other tools use.
    pub id: String,
    /// Its alias, else its name.
    pub name: String,
    /// The endpoint, which names who serves it (`llamacpp`, `vllm`, or a hosted endpoint).
    pub endpoint: String,
    pub hosted: bool,
    pub exposed: bool,
}

/// Every model the API serves or could serve with an opt-in: local models first, then the
/// enabled rows of the model table that are hosted.
pub(crate) fn candidates(state: &DaemonState) -> Vec<Candidate> {
    let settings = state.settings();
    let config = &settings.api.openai_compatible;
    let mut found: Vec<Candidate> = Vec::new();
    for row in state.local_models().models {
        if row.problem.is_some() {
            continue;
        }
        let id = format!("{}:{}", row.runtime, row.id);
        if settings.models.hidden.contains(&id) || settings.models.is_disabled(&id) {
            continue;
        }
        let name = catalog_alias(&settings, &id)
            .or(row.alias)
            .unwrap_or_else(|| row.id.clone());
        found.push(Candidate {
            id,
            name,
            endpoint: row.runtime,
            hosted: false,
            exposed: true,
        });
    }
    // Imperium Cloud rows are served only once the user allowed the local API to spend.
    let cloud_allowed = std::cell::OnceCell::new();
    for entry in settings
        .models
        .catalog
        .iter()
        .filter(|entry| settings.models.row_enabled(entry))
    {
        let (endpoint, _) = entry.spec.split_once(':').unwrap_or((&entry.spec, ""));
        if is_local_endpoint(endpoint) || found.iter().any(|known| known.id == entry.spec) {
            continue;
        }
        if settings
            .endpoints
            .get(endpoint)
            .is_some_and(imperium_config::is_imperium_kind)
            && !*cloud_allowed.get_or_init(|| crate::cloud::limits(state).allow_local_api)
        {
            continue;
        }
        found.push(Candidate {
            id: entry.spec.clone(),
            name: entry.alias.clone().unwrap_or_else(|| entry.id.clone()),
            endpoint: endpoint.to_string(),
            hosted: true,
            exposed: config.expose.contains(&entry.spec)
                && settings.endpoints.contains_key(endpoint),
        });
    }
    found
}

/// Why an Imperium Cloud model is refused before the user let the local API spend the wallet.
pub(crate) const CLOUD_NOT_ALLOWED: &str = "Imperium Cloud models are not available through the \
     local API until you allow it in the Imperium Cloud settings.";

/// Whether `id` is an Imperium Cloud row the user turned on for the API, left out of
/// [`candidates`] only because the caps do not allow the local API yet.
fn awaits_cloud_opt_in(state: &DaemonState, id: &str) -> bool {
    let settings = state.settings();
    let (endpoint, _) = id.split_once(':').unwrap_or((id, ""));
    settings
        .api
        .openai_compatible
        .expose
        .iter()
        .any(|spec| spec == id)
        && settings
            .models
            .catalog
            .iter()
            .any(|entry| entry.spec == id && settings.models.row_enabled(entry))
        && settings
            .endpoints
            .get(endpoint)
            .is_some_and(imperium_config::is_imperium_kind)
        && !crate::cloud::limits(state).allow_local_api
}

/// The model the API serves under `id`, or why it does not.
pub(crate) fn find(state: &DaemonState, id: &str) -> Result<Candidate, String> {
    let all = candidates(state);
    match all.into_iter().find(|candidate| candidate.id == id) {
        Some(candidate) if candidate.exposed => Ok(candidate),
        Some(_) => Err(
            "It is a hosted model, and hosted models are served only when you turn them on \
             for the API in Settings → API."
                .into(),
        ),
        None if awaits_cloud_opt_in(state, id) => Err(CLOUD_NOT_ALLOWED.into()),
        None => Err("GET /v1/models lists the models it serves.".into()),
    }
}

pub(crate) fn is_local_endpoint(endpoint: &str) -> bool {
    imperium_config::is_local_endpoint(endpoint)
}

/// Whether the model's server takes `tools`. llama.cpp is always started with `--jinja`, which
/// renders them through the model's chat template; vLLM needs `--enable-auto-tool-choice`
/// among its extra arguments; a hosted endpoint is assumed to speak the OpenAI API.
pub(crate) fn supports_tools(settings: &Settings, spec: &str) -> bool {
    let endpoint = spec.split_once(':').map_or(spec, |(endpoint, _)| endpoint);
    match endpoint {
        VLLM_ENDPOINT => settings
            .runtime
            .vllm
            .extra_args
            .iter()
            .any(|arg| arg == "--enable-auto-tool-choice"),
        _ => true,
    }
}

fn catalog_alias(settings: &Settings, spec: &str) -> Option<String> {
    settings
        .models
        .catalog
        .iter()
        .find(|entry| entry.spec == spec)
        .and_then(|entry| entry.alias.clone())
}
