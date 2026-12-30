use super::*;

pub(super) fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message.into())
}

pub(super) fn internal(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INTERNAL_ERROR, message.into())
}

/// The message for something that sets local models up (a download, a runtime install or
/// update) while they are off.
pub(crate) fn local_off_message(what: &str) -> String {
    format!(
        "{what} is refused while local models are off (the default): turn them on first with `imperium config set models.local.enabled true` or on the desktop app's Local models page"
    )
}

/// Refuses `what` while local models are off.
pub(crate) fn require_local_on(state: &DaemonState, what: &str) -> Result<(), ErrorObject> {
    if state.settings().models.local.enabled {
        Ok(())
    } else {
        Err(invalid(local_off_message(what)))
    }
}

/// Writes `key` to the user's config file and applies the setting to the running daemon with
/// `apply`, which copies the new value from freshly loaded settings into the live ones.
pub(super) fn save(
    state: &DaemonState,
    key: &str,
    value: &Value,
    apply: impl FnOnce(&mut Settings, &Settings),
) -> Result<(), ErrorObject> {
    refuse_disabled_default(state, key, value)?;
    imperium_config::set_user_setting(state.paths(), key, value, std::env::vars())
        .map_err(set_error)?;
    tracing::info!(%key, "the app changed a setting in the user config");
    apply_saved(state, apply)
}

/// Refuses writing a model that is switched off to `models.default` (by spec or table id).
pub(crate) fn refuse_disabled_default(
    state: &DaemonState,
    key: &str,
    value: &Value,
) -> Result<(), ErrorObject> {
    let (true, Some(named)) = (key == "models.default", value.as_str()) else {
        return Ok(());
    };
    let settings = state.settings();
    let spec = settings.models.spec_of(named);
    if settings.models.is_disabled(spec) {
        let why = if settings.models.local_off_for(spec) {
            "local models are off; turn them on (models.local.enabled, or the desktop app's Local models page)"
        } else {
            "turn it on in Settings → Models"
        };
        return Err(invalid(format!(
            "{spec} is turned off; {why} before making it the default"
        )));
    }
    Ok(())
}

pub(super) fn set_error(error: SetError) -> ErrorObject {
    match error {
        SetError::Write { .. } => internal(error.to_string()),
        _ => invalid(error.to_string()),
    }
}

/// Reads the configuration again after the user file changed and applies part of it to the
/// running daemon with `apply`.
pub(crate) fn apply_saved(
    state: &DaemonState,
    apply: impl FnOnce(&mut Settings, &Settings),
) -> Result<(), ErrorObject> {
    let config = imperium_config::load(state.paths(), None, std::env::vars())
        .map_err(|error| internal(error.to_string()))?;
    let fresh = config
        .settings()
        .map_err(|error| internal(error.to_string()))?;
    let _saving = state
        .config_saves
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    state.remember_config(&config);
    let mut next = (*state.settings()).clone();
    apply(&mut next, &fresh);
    state.replace_settings(next);
    drop(_saving);
    // The change may be what a persistent agent that did not start was waiting for.
    state.retry_failed_environment_agents();
    Ok(())
}

/// Folders compare without trailing separators, and without regard to case on Windows.
pub(super) fn same_folder(a: &Path, b: &Path) -> bool {
    let key = |path: &Path| {
        let text = path.to_string_lossy().replace('\\', "/");
        let text = text.trim_end_matches('/').to_string();
        if cfg!(windows) {
            text.to_lowercase()
        } else {
            text
        }
    };
    key(a) == key(b)
}

pub(super) fn folder_list(folders: &[PathBuf]) -> Value {
    Value::Array(
        folders
            .iter()
            .map(|folder| Value::String(folder.display().to_string()))
            .collect(),
    )
}

/// Scans the model folders again (starting the local runtime when this is the first folder)
/// and returns the listing.
pub(super) async fn rescan(state: Arc<DaemonState>) -> Result<LocalModelListResult, ErrorObject> {
    let scanning = Arc::clone(&state);
    tokio::task::spawn_blocking(move || scanning.rescan_local_models())
        .await
        .map_err(|error| internal(format!("the rescan failed: {error}")))?;
    Ok(state.local_models())
}

/// `models.rescan`: scans the model folders again and reports what was found. It lists models
/// whatever `models.local.enabled` says and turns nothing on.
pub(crate) async fn rescan_models(
    state: Arc<DaemonState>,
) -> Result<ModelRescanResult, ErrorObject> {
    let before: std::collections::BTreeSet<String> = state
        .local_models()
        .models
        .into_iter()
        .map(|row| row.id)
        .collect();
    let listing = rescan(state).await?;
    let after: std::collections::BTreeSet<String> =
        listing.models.iter().map(|row| row.id.clone()).collect();
    Ok(ModelRescanResult {
        found: u32::try_from(after.len()).unwrap_or(u32::MAX),
        added: after.difference(&before).cloned().collect(),
        removed: before.difference(&after).cloned().collect(),
        listing,
    })
}

/// `models.add_folder`.
pub(crate) async fn add_folder(
    state: Arc<DaemonState>,
    params: ModelFolderParams,
) -> Result<LocalModelListResult, ErrorObject> {
    let folder = PathBuf::from(params.path.trim());
    if !folder.is_absolute() {
        return Err(invalid(format!(
            "{} is not an absolute path; choose a folder with the folder picker",
            folder.display()
        )));
    }
    if !folder.is_dir() {
        return Err(invalid(format!(
            "{} is not a folder on this machine",
            folder.display()
        )));
    }
    let mut folders = state.settings().models.folders.clone();
    if !folders.iter().any(|known| same_folder(known, &folder)) {
        folders.push(folder);
        save(
            &state,
            "models.folders",
            &folder_list(&folders),
            |next, fresh| {
                next.models.folders.clone_from(&fresh.models.folders);
                // Folders are local setup: with the switch unset, it follows them.
                next.models.local.enabled = fresh.models.local.enabled;
            },
        )?;
    }
    rescan(state).await
}

/// `models.remove_folder`.
pub(crate) async fn remove_folder(
    state: Arc<DaemonState>,
    params: ModelFolderParams,
) -> Result<LocalModelListResult, ErrorObject> {
    let folder = PathBuf::from(params.path.trim());
    let current = state.settings().models.folders.clone();
    let kept: Vec<PathBuf> = current
        .iter()
        .filter(|known| !same_folder(known, &folder))
        .cloned()
        .collect();
    if kept.len() == current.len() {
        return Err(invalid(format!(
            "{} is not one of your model folders (models.folders)",
            folder.display()
        )));
    }
    save(
        &state,
        "models.folders",
        &folder_list(&kept),
        |next, fresh| {
            next.models.folders.clone_from(&fresh.models.folders);
            next.models.local.enabled = fresh.models.local.enabled;
        },
    )?;
    rescan(state).await
}

/// The spec a model is used by, checked: a model-table id's spec, or a spec (a bare local id
/// is qualified, see `ModelSettings::qualify_default`) whose endpoint is configured and whose
/// local model exists. `models.use` and `config.set models.default` both go through it.
pub(crate) fn spec_of(state: &DaemonState, model: &str) -> Result<String, ErrorObject> {
    let model = model.trim();
    if model.is_empty() {
        return Err(invalid("name a model"));
    }
    let settings = state.settings();
    if let Some(row) = settings.models.catalog.iter().find(|row| row.id == model) {
        return Ok(row.spec.clone());
    }
    let local = state.local_models();
    let rows: Vec<(String, String)> = local
        .models
        .iter()
        .map(|row| (row.runtime.to_string(), row.id.to_string()))
        .collect();
    let pairs: Vec<(&str, &str)> = rows.iter().map(|(r, i)| (r.as_str(), i.as_str())).collect();
    let spec = settings
        .models
        .qualify_default(model, Some(&pairs))
        .map_err(invalid)?;
    let (endpoint, name) = spec.split_once(':').unwrap_or_default();
    match endpoint {
        imperium_config::LLAMACPP_ENDPOINT | "vllm" => {
            if !rows
                .iter()
                .any(|(runtime, id)| runtime == endpoint && id == name)
            {
                let ids: Vec<&str> = rows
                    .iter()
                    .filter(|(runtime, _)| runtime == endpoint)
                    .map(|(_, id)| id.as_str())
                    .collect();
                let available = if ids.is_empty() {
                    "none found".to_string()
                } else {
                    ids.join(", ")
                };
                return Err(invalid(format!(
                    "no {endpoint} model {name:?} in the model folders (available: {available})"
                )));
            }
        }
        _ if !settings.endpoints.contains_key(endpoint) => {
            return Err(invalid(format!(
                "endpoint {endpoint:?} is not configured under [endpoints]"
            )));
        }
        _ => {}
    }
    Ok(spec)
}

/// `models.use`.
pub(crate) fn use_model(
    state: &DaemonState,
    params: ModelUseParams,
) -> Result<ModelUseResult, ErrorObject> {
    let spec = spec_of(state, &params.model)?;
    let settings = state.settings();
    if settings.models.is_disabled(&spec) {
        let why = if settings.models.local_off_for(&spec) {
            "local models are off; turn them on (models.local.enabled, or the desktop app's Local models page)"
        } else {
            "turn it on in Settings → Models"
        };
        return Err(invalid(format!(
            "{spec} is turned off; {why} before making it the default"
        )));
    }
    save(
        state,
        "models.default",
        &Value::String(spec.clone()),
        |next, fresh| {
            next.models.default.clone_from(&fresh.models.default);
        },
    )?;
    Ok(ModelUseResult { default: spec })
}

/// `models.add_endpoint`: saves `[endpoints.<id>]` (its API key to the keychain), and makes
/// `<id>:<model>` the default when asked.
pub(crate) fn add_endpoint(
    state: &DaemonState,
    params: ModelAddEndpointParams,
) -> Result<ModelAddEndpointResult, ErrorObject> {
    let id = params.id.trim().to_ascii_lowercase();
    if !imperium_config::valid_endpoint_id(&id) {
        return Err(invalid(
            "an endpoint name is 1-40 lowercase letters, digits, '_' or '-' (not llamacpp or vllm)",
        ));
    }
    let secret = match params.api_key.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(key) => {
            let name: imperium_config::SecretName = format!("{id}-api-key")
                .parse()
                .map_err(|error: imperium_config::SecretError| invalid(error.to_string()))?;
            state.secrets().store(&name, key).map_err(|error| {
                crate::rpc::errors::secret_failure(&error, "could not store the API key")
            })?;
            Some(name)
        }
    };
    imperium_config::save_endpoint(
        state.paths(),
        &id,
        &params.base_url,
        secret.as_ref(),
        std::env::vars(),
    )
    .map_err(set_error)?;
    tracing::info!(endpoint = %id, "the app added an endpoint to the user config");
    apply_saved(state, |next, fresh| {
        next.endpoints.clone_from(&fresh.endpoints);
    })?;
    let model = params.model.as_deref().map(str::trim).unwrap_or_default();
    let default = if params.make_default && !model.is_empty() {
        Some(
            use_model(
                state,
                ModelUseParams {
                    model: format!("{id}:{model}"),
                },
            )?
            .default,
        )
    } else {
        None
    };
    Ok(ModelAddEndpointResult { id, default })
}

/// What a chat completion said: the reply, completion tokens, and the server's own speed.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Answer {
    pub reply: String,
    pub completion_tokens: u32,
    pub tokens_per_s: Option<f64>,
}

/// Reads an OpenAI-compatible chat completion; a reasoning model's thinking stands in for an
/// empty reply. llama.cpp adds `timings.predicted_per_second`.
pub(crate) fn read_answer(body: &Value) -> Answer {
    let message = &body["choices"][0]["message"];
    let content = message["content"].as_str().unwrap_or_default().trim();
    let reply = if content.is_empty() {
        message["reasoning_content"]
            .as_str()
            .map(|thinking| format!("(thinking) {}", thinking.trim()))
            .unwrap_or_default()
    } else {
        content.to_string()
    };
    Answer {
        reply,
        completion_tokens: body["usage"]["completion_tokens"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or_default(),
        tokens_per_s: body["timings"]["predicted_per_second"]
            .as_f64()
            .filter(|rate| rate.is_finite() && *rate > 0.0),
    }
}
