//! `models.config` and `models.set_config`: per-model settings the desktop app saves to
//! `<config dir>/models.toml` (the app layer, see docs/10-configuration.md#layers) and applies
//! to the running daemon.

use std::path::Path;
use std::sync::PoisonError;

use imperium_config::{
    CACHE_TYPES, Config, LocalModelSettings, NO_CONTEXT_LIMIT, Settings, TableOverride,
    check_local_model, load_layers, replace_app_layer,
};
use imperium_protocol::methods::{
    LocalLaunchEffective, LocalModelConfig, ModelConfigResult, ModelSetConfigParams,
    TableModelConfig, TableModelEffective, TableModelSettings,
};
use toml::{Table, Value};

use crate::state::DaemonState;

mod wire;

use self::wire::{effective, from_local, local_table, strings, table_table, to_local};

const HEADER: &str = "# Written by the Imperium desktop app (Models dialog). Settings saved there\n\
                      # win over config.toml, key by key. The app rewrites this file.\n\n";

/// Every local model's settings and every model-table row's, as saved and as in effect.
pub(crate) fn config(state: &DaemonState) -> ModelConfigResult {
    let file = state.paths().app_models_file();
    let saved = read_app_file(&file).unwrap_or_else(|error| {
        tracing::warn!("{error}");
        Table::new()
    });
    result(state, &state.settings(), &saved)
}

/// Saves the updates to the app layer and applies them; with `dry_run`, only checks them and
/// returns what the result would be.
pub(crate) fn set_config(
    state: &DaemonState,
    params: ModelSetConfigParams,
) -> Result<ModelConfigResult, String> {
    let _saving = state
        .config_saves
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let paths = state.paths();
    let file = paths.app_models_file();
    // A file that is not valid TOML is not overwritten: what it held would be lost.
    let mut saved = read_app_file(&file)?;
    let current = state.settings();
    for update in &params.local {
        let model = state
            .local_runtime()
            .and_then(|local| {
                local
                    .supervisor
                    .models()
                    .into_iter()
                    .find(|m| m.id == update.id)
            })
            .ok_or_else(|| format!("local model {}: no such model in models.folders", update.id))?;
        let settings = &update.settings;
        if model.format != imperium_local::scan::Format::Gguf
            && (settings.cache_type_k.is_some()
                || settings.cache_type_v.is_some()
                || settings.flash_attn.is_some()
                || settings.max_gpu_layers.is_some())
        {
            return Err(format!(
                "local model {}: cache types, flash attention and GPU layers do not apply to a {} model",
                update.id,
                runtime_name(model.format)
            ));
        }
        if model.format != imperium_local::scan::Format::Gguf && settings.draft_model.is_some() {
            return Err(format!(
                "local model {}: a draft model does not apply to a {} model",
                update.id,
                runtime_name(model.format)
            ));
        }
        if settings.draft_model.as_deref() == Some(update.id.as_str()) {
            return Err(format!(
                "local model {}: draft_model may not be the model itself",
                update.id
            ));
        }
        check_local_model(&to_local(settings))
            .map_err(|reason| format!("local model {}: {reason}", update.id))?;
        set_entry(
            &mut saved,
            &["runtime", "llamacpp", "models"],
            &update.id,
            local_table(settings),
        );
    }
    for update in &params.table {
        if !current.models.catalog.iter().any(|row| row.id == update.id) {
            return Err(format!(
                "model table row {}: no such row in models.catalog",
                update.id
            ));
        }
        let settings = &update.settings;
        if settings.input_usd_per_mtok.is_some() != settings.output_usd_per_mtok.is_some() {
            return Err(format!(
                "model table row {}: set both prices or neither",
                update.id
            ));
        }
        imperium_config::check_alias(settings.alias.as_deref())
            .and_then(|()| imperium_config::check_card(settings.card.as_deref()))
            .map_err(|reason| format!("model table row {}: {reason}", update.id))?;
        if settings.context_window == Some(0) {
            return Err(format!(
                "model table row {}: context_window needs a value of at least 1",
                update.id
            ));
        }
        set_entry(
            &mut saved,
            &["models", "overrides"],
            &update.id,
            table_table(settings),
        );
    }
    if let Some(hidden) = &params.hidden {
        set_specs(&mut saved, "hidden", hidden);
    }
    if let Some(disabled) = &params.disabled {
        set_specs(&mut saved, "disabled", disabled);
    }
    let candidate = candidate(state, &file, &saved)?;
    refuse_disabled_default(&current, &candidate)?;
    if params.dry_run {
        return Ok(result(state, &candidate, &saved));
    }
    save_and_apply(state, &file, &saved, &current, &candidate)?;
    Ok(result(state, &state.settings(), &saved))
}

/// Writes `saved` as the app file and makes `candidate` (built from it) the live model settings.
fn save_and_apply(
    state: &DaemonState,
    file: &Path,
    saved: &Table,
    current: &Settings,
    candidate: &Settings,
) -> Result<(), String> {
    write_app_file(file, saved)?;
    apply(state, current, candidate);
    Ok(())
}

/// Makes `candidate`'s model settings (built from the app file) live.
fn apply(state: &DaemonState, current: &Settings, candidate: &Settings) {
    let mut next = current.clone();
    next.models = candidate.models.clone();
    next.runtime.llamacpp.models = candidate.runtime.llamacpp.models.clone();
    for (id, endpoint) in &mut next.endpoints {
        if let Some(updated) = candidate.endpoints.get(id) {
            endpoint.pricing.clone_from(&updated.pricing);
        }
    }
    state.replace_settings(next);
    let applied = state.settings();
    if let Some(local) = state.local_runtime() {
        local.apply_model_settings(&applied);
    }
}

/// How often the app file is checked for an edit made behind the daemon's back.
const APP_FILE_POLL: std::time::Duration = std::time::Duration::from_secs(3);

/// Whether a read of the app file should be applied now. An empty read (the file missing, or
/// caught between an editor truncating it and writing it) is never applied, and a changed read
/// is applied only once the next poll reads it the same: the last good settings stay in effect
/// meanwhile, and a half-written file is retried. `pending` holds the changed read awaiting
/// that second look.
fn settled(seen: &Option<Table>, pending: &mut Option<Table>, now: &Option<Table>) -> bool {
    let Some(now) = now.as_ref().filter(|table| !table.is_empty()) else {
        *pending = None;
        return false;
    };
    if seen.as_ref() == Some(now) {
        *pending = None;
        return false;
    }
    if pending.as_ref() == Some(now) {
        *pending = None;
        return true;
    }
    *pending = Some(now.clone());
    false
}

/// Checks the app file every few seconds for a change made behind the daemon's back (a hand
/// edit of `models.toml`) and applies it as a save from the app would be, for the daemon's
/// life. A change is applied once two polls read it the same, and an empty file is not applied
/// at all (see [`settled`]). `config.toml` edits still wait for a restart.
pub fn watch_app_file(state: std::sync::Arc<DaemonState>) {
    tokio::spawn(async move {
        // Nothing seen yet: the first non-empty read is compared with the live settings by
        // `reload_app_file`, so an edit made as the daemon starts is not missed.
        let mut seen: Option<Table> = None;
        let mut pending = None;
        let mut tick = tokio::time::interval(APP_FILE_POLL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            let file = state.paths().app_models_file();
            let now = tokio::task::spawn_blocking(move || read_app_file(&file).ok())
                .await
                .unwrap_or(None);
            if !settled(&seen, &mut pending, &now) {
                continue;
            }
            let applying = std::sync::Arc::clone(&state);
            let applied = tokio::task::spawn_blocking(move || reload_app_file(&applying)).await;
            match applied {
                Ok(Ok(_)) => seen = now,
                Ok(Err(error)) => {
                    tracing::warn!("models.toml was edited but not applied: {error}");
                    seen = now;
                }
                Err(_) => {}
            }
        }
    });
}

/// Reads the app file again and makes the model settings it holds live, as a save through
/// `models.set_config` would. Returns whether anything changed. A file that is not valid TOML,
/// or whose settings do not load, changes nothing and is reported.
pub fn reload_app_file(state: &DaemonState) -> Result<bool, String> {
    let _saving = state
        .config_saves
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let file = state.paths().app_models_file();
    let saved = read_app_file(&file)?;
    let current = state.settings();
    let candidate = candidate(state, &file, &saved)?;
    if candidate.models == current.models
        && candidate.runtime.llamacpp.models == current.runtime.llamacpp.models
    {
        return Ok(false);
    }
    tracing::info!(file = %file.display(), "models.toml changed; applying its model settings");
    apply(state, &current, &candidate);
    Ok(true)
}

/// Sets one setting of local model `id` in the app file (or removes it, for a null `value`)
/// and applies it at once, as the model dialog does: `config.set` on
/// `runtime.llamacpp.models."<id>".<setting>`. Returns the saved value (null once removed).
pub(crate) fn set_local_key(
    state: &DaemonState,
    id: &str,
    setting: &str,
    value: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let _saving = state
        .config_saves
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let file = state.paths().app_models_file();
    let mut saved = read_app_file(&file)?;
    let path = CardKind::Local.path();
    let mut entry: Table = saved_entry(&saved, path, id).unwrap_or_default();
    let written = if value.is_null() {
        entry.remove(setting);
        None
    } else {
        let toml = Value::try_from(value).map_err(|error| format!("{id}.{setting}: {error}"))?;
        entry.insert(setting.to_string(), toml.clone());
        Some(toml)
    };
    // A setting a local model does not have would be kept and never read: refused.
    if written.is_some() {
        let known: LocalModelSettings = Value::Table(entry.clone())
            .try_into()
            .map_err(|error| format!("local model {id}: {error}"))?;
        let known = Table::try_from(known).map_err(|error| error.to_string())?;
        if !known.contains_key(setting) {
            return Err(format!("local model {id} has no setting {setting:?}"));
        }
    }
    set_entry(&mut saved, path, id, entry);
    let current = state.settings();
    let candidate = candidate(state, &file, &saved)?;
    if let Some(settings) = candidate.runtime.llamacpp.models.get(id) {
        check_local_model(settings).map_err(|reason| format!("local model {id}: {reason}"))?;
    }
    save_and_apply(state, &file, &saved, &current, &candidate)?;
    Ok(written.map_or(serde_json::Value::Null, |toml| {
        serde_json::to_value(toml).unwrap_or(serde_json::Value::Null)
    }))
}

/// Where a model's card is saved in the app file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CardKind {
    /// A model table row: `models.overrides."<id>".card`.
    Table,
    /// A local model: `runtime.llamacpp.models."<id>".card`.
    Local,
}

impl CardKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            CardKind::Table => "table",
            CardKind::Local => "local",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<CardKind> {
        match text {
            "table" => Some(CardKind::Table),
            "local" => Some(CardKind::Local),
            _ => None,
        }
    }

    fn path(self) -> &'static [&'static str] {
        match self {
            CardKind::Table => &["models", "overrides"],
            CardKind::Local => &["runtime", "llamacpp", "models"],
        }
    }
}

/// A card written by [`set_card`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CardChange {
    /// The table row id or local model id the card was saved under.
    pub id: String,
    pub kind: CardKind,
    /// What the app file held before.
    pub before: Option<String>,
    pub after: Option<String>,
}

/// The name of the runtime that serves `format`, for messages.
fn runtime_name(format: imperium_local::scan::Format) -> &'static str {
    match format {
        imperium_local::scan::Format::Gguf => "llama.cpp",
        imperium_local::scan::Format::Safetensors => "vLLM",
        imperium_local::scan::Format::CursusSafetensors => "Cursus",
    }
}

/// Finds where `model` keeps its card: a model table row by id (or by spec), else a local model
/// by id (or by its `llamacpp:` / `vllm:` / `cursus:` spec).
pub(crate) fn card_target(state: &DaemonState, model: &str) -> Result<(String, CardKind), String> {
    let model = model.trim();
    let settings = state.settings();
    if let Some(row) = settings.models.catalog.iter().find(|row| row.id == model) {
        return Ok((row.id.clone(), CardKind::Table));
    }
    let local_id = model
        .strip_prefix("llamacpp:")
        .or_else(|| model.strip_prefix("vllm:"))
        .or_else(|| model.strip_prefix(imperium_policy::old_runtime::NEW_PREFIX))
        .or_else(|| model.strip_prefix(imperium_policy::old_runtime::PREFIX))
        .unwrap_or(model);
    let local = state.local_runtime().and_then(|local| {
        local
            .supervisor
            .models()
            .into_iter()
            .find(|found| found.id == local_id)
    });
    if let Some(found) = local {
        return Ok((found.id, CardKind::Local));
    }
    if let Some(row) = settings.models.catalog.iter().find(|row| row.spec == model) {
        return Ok((row.id.clone(), CardKind::Table));
    }
    Err(format!(
        "no model {model}: name a model table id or a local model id, as list_models shows them"
    ))
}

/// Sets (or, with `None`, clears) the card of `id` in the app file and applies it at once, like
/// the model dialog does. With `expect`, the card must still be what it says (for undo), or
/// nothing is written.
pub(crate) fn set_card(
    state: &DaemonState,
    id: &str,
    kind: CardKind,
    card: Option<&str>,
    expect: Option<Option<&str>>,
) -> Result<CardChange, String> {
    let card = card.map(str::trim).filter(|card| !card.is_empty());
    imperium_config::check_card(card).map_err(|reason| format!("card of {id}: {reason}"))?;
    let _saving = state
        .config_saves
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let file = state.paths().app_models_file();
    let mut saved = read_app_file(&file)?;
    let mut entry: Table = saved_entry(&saved, kind.path(), id).unwrap_or_default();
    let before = entry
        .get("card")
        .and_then(Value::as_str)
        .map(str::to_string);
    if let Some(expected) = expect
        && before.as_deref() != expected
    {
        return Err(format!(
            "the card of {id} was changed since; edit it in the model settings instead"
        ));
    }
    match card {
        Some(card) => {
            entry.insert("card".into(), Value::String(card.to_string()));
        }
        None => {
            entry.remove("card");
        }
    }
    set_entry(&mut saved, kind.path(), id, entry);
    let current = state.settings();
    let candidate = candidate(state, &file, &saved)?;
    save_and_apply(state, &file, &saved, &current, &candidate)?;
    Ok(CardChange {
        id: id.to_string(),
        kind,
        before,
        after: card.map(str::to_string),
    })
}

/// The settings the configuration layers would give with `saved` as the app layer, checked
/// strictly: any invalid value refuses the save. The other layers are the ones the live
/// settings were built from, so edits made to config.toml since the daemon started are not
/// picked up by a save (they apply on restart); without them (settings given alone) they are
/// read again.
fn candidate(state: &DaemonState, file: &Path, saved: &Table) -> Result<Settings, String> {
    let layers = match state.config_layers() {
        Some(layers) => layers,
        None => {
            load_layers(state.paths(), None, std::env::vars()).map_err(|error| error.to_string())?
        }
    };
    let layers = replace_app_layer(layers, file.to_path_buf(), saved.clone());
    Config::from_layers(layers)
        .settings()
        .map_err(|error| error.to_string())
}

/// Reads the app file; one that is missing counts as empty, one that cannot be read or is not
/// valid TOML is an error naming the file.
fn read_app_file(file: &Path) -> Result<Table, String> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Table::new()),
        Err(error) => return Err(format!("could not read {}: {error}", file.display())),
    };
    text.parse().map_err(|error| {
        format!(
            "{} is not valid TOML, so it was not overwritten; fix or remove it first: {error}",
            file.display()
        )
    })
}

/// Writes the app file through a temporary file, so a crash never leaves half of it.
fn write_app_file(file: &Path, saved: &Table) -> Result<(), String> {
    let body = toml::to_string(saved).map_err(|error| error.to_string())?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|error| format!("could not create {}: {error}", dir.display()))?;
    }
    let temp = file.with_extension("toml.tmp");
    std::fs::write(&temp, format!("{HEADER}{body}"))
        .map_err(|error| format!("could not write {}: {error}", temp.display()))?;
    std::fs::rename(&temp, file)
        .map_err(|error| format!("could not replace {}: {error}", file.display()))
}

/// Refuses switching off the model new sessions start on (`models.default`): the user picks
/// another default first (`models.use`), so a new session never starts on a model that is off.
/// A default that was already off before this save (a hand edit) does not block other changes.
fn refuse_disabled_default(current: &Settings, candidate: &Settings) -> Result<(), String> {
    let Some(default) = candidate.models.default.as_deref() else {
        return Ok(());
    };
    // `models.default` may be a model table id as well as a spec.
    let spec = candidate.models.spec_of(default);
    if candidate.models.is_disabled(spec) && !current.models.is_disabled(spec) {
        return Err(format!(
            "{spec} is the default model for new sessions, so it cannot be turned off. Choose \
             another default model first, then turn this one off"
        ));
    }
    Ok(())
}

/// Sets `models.<key>` (a list of model specs, such as `hidden` or `disabled`) to `specs`
/// (sorted, each once), or removes it when there are none.
fn set_specs(saved: &mut Table, key: &str, specs: &[String]) {
    let mut specs: Vec<String> = specs
        .iter()
        .map(|spec| spec.trim().to_string())
        .filter(|spec| !spec.is_empty())
        .collect();
    specs.sort();
    specs.dedup();
    let Some(models) = saved
        .entry("models".to_string())
        .or_insert_with(|| Value::Table(Table::new()))
        .as_table_mut()
    else {
        return;
    };
    if specs.is_empty() {
        models.remove(key);
    } else {
        models.insert(key.into(), strings(&specs));
    }
}

/// Sets (or, when `entry` is empty, removes) `id` under the table at `path`.
fn set_entry(saved: &mut Table, path: &[&str], id: &str, entry: Table) {
    let mut table = &mut *saved;
    for key in path {
        let Some(next) = table
            .entry((*key).to_string())
            .or_insert_with(|| Value::Table(Table::new()))
            .as_table_mut()
        else {
            return;
        };
        table = next;
    }
    if entry.is_empty() {
        table.remove(id);
    } else {
        table.insert(id.to_string(), Value::Table(entry));
    }
}

/// Tokens a KV estimate assumes at most when the context one agent gets is unknown.
const UNSIZED_KV_CONTEXT: u32 = 32_768;

/// The context a listing row reports for one agent: the loaded model's, else the configured
/// limit cut to a smaller planned pool. `None` when it is `auto` and was never sized
/// ([`NO_CONTEXT_LIMIT`] is not a number of tokens).
pub(crate) fn listed_context(
    loaded: Option<u32>,
    configured: u32,
    launch_pool: u32,
    planned_pool: u32,
) -> Option<u32> {
    let context = loaded.unwrap_or(if planned_pool < launch_pool {
        configured.min(planned_pool)
    } else {
        configured
    });
    (context != NO_CONTEXT_LIMIT).then_some(context)
}

/// The context a row's KV estimate is for: the listed one, else what the model was trained for,
/// capped at [`UNSIZED_KV_CONTEXT`]. `None` when neither is known, so there is no estimate.
pub(crate) fn kv_context(listed: Option<u32>, trained: Option<u64>) -> Option<u32> {
    listed.or_else(|| {
        trained.map(|tokens| {
            u32::try_from(tokens).map_or(UNSIZED_KV_CONTEXT, |t| t.min(UNSIZED_KV_CONTEXT))
        })
    })
}

/// The saved entry for `id` under `path`, when it reads as a `T`.
fn saved_entry<T: serde::de::DeserializeOwned>(
    saved: &Table,
    path: &[&str],
    id: &str,
) -> Option<T> {
    let mut table = saved;
    for key in path {
        table = table.get(*key)?.as_table()?;
    }
    table.get(id)?.clone().try_into().ok()
}

/// The result for `settings` (live or candidate) with `saved` as the app file's content.
fn result(state: &DaemonState, settings: &Settings, saved: &Table) -> ModelConfigResult {
    let llama = &settings.runtime.llamacpp;
    let local = state.local_runtime().map_or_else(Vec::new, |runtime| {
        let supervisor = &runtime.supervisor;
        let mut models = supervisor.models();
        models.sort_by(|a, b| a.id.cmp(&b.id));
        let loaded = supervisor.loaded();
        models
            .iter()
            .map(|model| {
                // Sized for the model like the supervisor sizes it: the context ceiling, and
                // the pool it starts with (or has grown to). The memory figures are those of
                // the pool at its ceiling, what the model may reserve, not of its start.
                let (launch, footprint, placement) =
                    supervisor.config_estimate(model, &settings.launch_of(&model.id));
                let cpu_lane = settings.cpu_row(&model.id).is_some();
                let (draft_in_use, draft_notice) = supervisor.draft_state(model, &launch);
                let spec = format!("{}:{}", model.format.endpoint(), model.id);
                LocalModelConfig {
                    id: model.id.clone(),
                    runtime: model.format.endpoint().into(),
                    saved: from_local(
                        saved_entry(saved, &["runtime", "llamacpp", "models"], &model.id)
                            .unwrap_or_default(),
                    ),
                    effective: LocalLaunchEffective {
                        // Without the model's KV size per token the planner estimates the
                        // cache from the file size, whatever the pool: no token count then.
                        pool_max: if model
                            .info
                            .kv_bytes_per_token_kv(
                                imperium_local::planner::cache_element_bytes(&launch.cache_type_k),
                                imperium_local::planner::cache_element_bytes(&launch.cache_type_v),
                            )
                            .is_some()
                        {
                            effective(&launch).pool_max
                        } else {
                            0
                        },
                        ..effective(&launch)
                    },
                    required_bytes: footprint.required_bytes(),
                    kv_pool_bytes: footprint.kv_bytes,
                    placement: runtime.placement_label(placement.as_ref(), cpu_lane).into(),
                    loaded: loaded.iter().any(|status| status.model_id == model.id),
                    reload_pending: supervisor
                        .loaded_launch(&model.id)
                        .is_some_and(|started| started.restarts_for(&launch)),
                    cpu_lane,
                    context_length: model.info.context_length,
                    metadata_card: imperium_local::card::metadata_card(model),
                    draft_in_use,
                    draft_notice,
                    // The model's own switch: the dialog edits `models.disabled`; the global
                    // one (`models.local.enabled`) is set in Settings → Local models.
                    enabled: !settings.models.is_switched_off(&spec),
                    weights_bytes: footprint.weights_bytes,
                    layers: footprint.layers,
                    // What the planner would do with the effective settings: the layers it
                    // offloads and the memory split between the GPU and system RAM.
                    gpu_layers: placement
                        .as_ref()
                        .and_then(|placed| match footprint.layers {
                            Some(layers) => Some(placed.gpu_layers.min(layers)),
                            // "Every layer" with no layer count in the header has no number.
                            None => (placed.gpu_layers != u32::MAX).then_some(placed.gpu_layers),
                        }),
                    vram_bytes: placement.as_ref().map_or(0, |placed| placed.vram_bytes),
                    ram_bytes: placement.as_ref().map_or(0, |placed| placed.ram_bytes),
                    cpu_moe_layers: placement
                        .as_ref()
                        .map(|placed| placed.cpu_moe_layers)
                        .filter(|layers| *layers > 0),
                    expert_bytes: (footprint.experts.layers > 0)
                        .then(|| footprint.experts.total_bytes()),
                    expert_layers: (footprint.experts.layers > 0)
                        .then_some(footprint.experts.layers),
                }
            })
            .collect()
    });
    let table = settings
        .models
        .catalog
        .iter()
        .map(|entry| {
            let (endpoint_id, model) = entry
                .spec
                .split_once(':')
                .unwrap_or((entry.spec.as_str(), ""));
            let endpoint = settings.endpoints.get(endpoint_id);
            let pricing = endpoint.and_then(|endpoint| endpoint.pricing.get(model));
            let own: TableOverride =
                saved_entry(saved, &["models", "overrides"], &entry.id).unwrap_or_default();
            TableModelConfig {
                id: entry.id.clone(),
                spec: entry.spec.clone(),
                location: entry.location.as_str().into(),
                endpoint_configured: endpoint.is_some(),
                saved: TableModelSettings {
                    alias: own.alias,
                    card: own.card,
                    enabled: own.enabled,
                    tier: own.tier.map(|tier| tier.as_str().into()),
                    tags: own.tags,
                    context_window: own.context_window,
                    input_usd_per_mtok: own.input_usd_per_mtok,
                    output_usd_per_mtok: own.output_usd_per_mtok,
                },
                effective: TableModelEffective {
                    alias: entry.alias.clone(),
                    card: entry.card.clone(),
                    enabled: entry.enabled,
                    tier: entry.tier.as_str().into(),
                    tags: entry.tags.clone(),
                    context_window: entry.context_window,
                    input_usd_per_mtok: pricing.map(|p| p.input_usd_per_mtok),
                    output_usd_per_mtok: pricing.map(|p| p.output_usd_per_mtok),
                },
            }
        })
        .collect();
    ModelConfigResult {
        local,
        table,
        defaults: effective(&llama.default_launch()),
        cache_types: CACHE_TYPES.iter().map(ToString::to_string).collect(),
        file: state.paths().app_models_file().display().to_string(),
        hidden: settings.models.hidden.clone(),
        disabled: settings.models.disabled.clone(),
        default_model: settings.models.default.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_config::ModelLaunch;

    #[test]
    fn an_unplaced_auto_context_row_lists_no_context_and_sizes_no_kv_for_the_sentinel() {
        // Placement `none`: no estimate, so the planned pool is the launch's own.
        let listed = listed_context(None, NO_CONTEXT_LIMIT, 16_384, 16_384);
        assert_eq!(listed, None);
        assert_eq!(kv_context(listed, None), None);
        assert_eq!(kv_context(listed, Some(131_072)), Some(32_768));
        assert_eq!(kv_context(listed, Some(8_192)), Some(8_192));
    }

    #[test]
    fn a_known_context_is_listed_and_a_smaller_planned_pool_cuts_it() {
        assert_eq!(listed_context(None, 65_536, 16_384, 16_384), Some(65_536));
        assert_eq!(
            listed_context(None, NO_CONTEXT_LIMIT, 16_384, 8_192),
            Some(8_192)
        );
        assert_eq!(
            listed_context(Some(4_096), NO_CONTEXT_LIMIT, 16_384, 16_384),
            Some(4_096)
        );
    }

    fn launch(pool_tokens: u32, pool_max: u32, pool_fixed: bool) -> ModelLaunch {
        ModelLaunch {
            cpu_moe_layers: Default::default(),
            moe_context_policy: Default::default(),
            context: 32_768,
            context_auto: false,
            pool_tokens,
            pool_fixed,
            pool_start_auto: false,
            pool_clamped: false,
            pool_max,
            slots: 4,
            cache_type_k: "f16".into(),
            cache_type_v: "f16".into(),
            flash_attn: "auto".into(),
            max_gpu_layers: None,
            max_wait_s: 600,
            max_output_tokens: 0,
            extra_args: Vec::new(),
            draft: None,
        }
    }

    #[test]
    fn the_pool_it_starts_with_and_the_most_it_may_grow_to_are_both_reported() {
        let sized = launch(8192, 131_072, false);
        assert_eq!(effective(&sized).pool_tokens, 8192, "what it starts with");
        assert_eq!(effective(&sized).pool_max, 131_072, "what it may reserve");
    }

    #[test]
    fn a_fixed_pool_is_its_own_ceiling() {
        assert_eq!(effective(&launch(65_536, 65_536, true)).pool_max, 65_536);
    }

    #[test]
    fn a_read_of_the_app_file_is_applied_only_when_non_empty_and_read_twice() {
        let table = |text: &str| Some(text.parse::<Table>().unwrap());
        let (good, edited) = (table("a = 1"), table("a = 2"));
        let mut pending = None;
        // Empty or missing: never applied, and it forgets a pending edit.
        assert!(!settled(&good, &mut pending, &Some(Table::new())));
        assert!(!settled(&good, &mut pending, &None));
        // A change waits for a second identical read.
        assert!(!settled(&good, &mut pending, &edited));
        assert!(settled(&good, &mut pending, &edited));
        // A change that differs between polls (half written) restarts the wait.
        assert!(!settled(&good, &mut pending, &edited));
        assert!(!settled(&good, &mut pending, &table("a = 3")));
        assert!(settled(&good, &mut pending, &table("a = 3")));
        // Unchanged: nothing to apply.
        assert!(!settled(&good, &mut pending, &good));
    }

    #[test]
    fn a_ceiling_below_the_start_is_not_reported_below_it() {
        assert_eq!(effective(&launch(16_384, 4096, false)).pool_max, 16_384);
    }
}
