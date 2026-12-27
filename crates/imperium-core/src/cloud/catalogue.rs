//! The model catalogue: `GET /v1/models` fetched while signed in, cached in
//! `<data>/cloud/catalogue.json`, and the add of one of its models to the model table.
//!
//! - **Fetching.** Only while signed in: signed out, nothing is asked of the gateway and the
//!   answer is empty. A caller that has just opened the Models panel or the picker passes
//!   `opened` and the catalogue is fetched again; otherwise it is fetched at most once an hour.
//!   Whoever asks, two fetch attempts are never closer than [`MIN_GAP`], counted from when the
//!   last attempt began whether it worked or not (the daemon remembers it in memory), so a
//!   client that sends `opened` in a loop (a paired phone may call `cloud.catalogue`), or a
//!   gateway that answers an error, does not become a stream of gateway calls. A fetch that
//!   fails, or is held back by the gap, answers with the earlier catalogue (empty if there is
//!   none), marked stale, and the last reason. Another key is never held back by, or shown, an
//!   earlier key's attempt, and sign-out forgets it; a cache made under another key is never used.
//! - **Nothing is routable on its own.** A catalogue entry is data for the picker. Routing reads
//!   only `[[models.catalog]]` rows, and the only way an entry becomes one is [`add_model`],
//!   which the user's own call (the desktop app, or a process of theirs) makes, so a paid model is
//!   reached only through a row the user made.
//! - **The row** is built here from the cached entry, never from what the caller sent:
//!   `location = "cloud"`, the tier the user chose, tags from the capabilities (`vision`,
//!   `reasoning`, `no-tools`) and the context window.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use imperium_cloud_client::catalogue::{ModelEntry, ModelList};
use imperium_cloud_client::key::ApiKey;
use imperium_cloud_client::routes;
use imperium_config::{CatalogEntry, Tier};
use imperium_protocol::jsonrpc::ErrorObject;
use imperium_protocol::methods::{
    CloudAddModelParams, CloudAddModelResult, CloudCatalogueModel, CloudCatalogueParams,
    CloudCatalogueResult, CloudModelPricing, CloudRoutePolicy,
};
use serde::{Deserialize, Serialize};

use super::money::format_amount;
use super::{
    NOT_SIGNED_IN, cloud_dir, gateway, gateway_refusal, http, internal, invalid, read_json,
    stored_key, with_key, write_json,
};
use crate::DaemonState;

/// The shortest wait between two catalogue fetches.
pub(super) const MIN_GAP: Duration = Duration::from_secs(2);
/// The last fetch attempt: when it began and what it ended in.
#[derive(Debug)]
pub(super) struct Attempt {
    at: std::time::Instant,
    /// The hint of the key the attempt was made under; another key is not held back by it.
    key_hint: String,
    error: Option<String>,
}

/// How long a fetched catalogue is used without being asked again.
const MAX_AGE_MS: u64 = 3_600_000;
/// The most entries kept: a catalogue is the gateway's data, and it is written to disk.
const MAX_MODELS: usize = 2_000;
/// The spec prefix of the `imperium` endpoint.
const SPEC_PREFIX: &str = "imperium:";

/// What `<data>/cloud/catalogue.json` holds. Never the key; `key_hint` (prefix and last four
/// characters) says which key fetched it.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CatalogueFile {
    fetched_at_ms: u64,
    key_hint: String,
    models: Vec<ModelEntry>,
}

fn catalogue_file(state: &DaemonState) -> PathBuf {
    cloud_dir(state.paths()).join("catalogue.json")
}

/// The cached catalogue's entry for the gateway model `id`, however old the cache is.
pub(super) fn cached_entry(state: &DaemonState, id: &str) -> Option<ModelEntry> {
    let file: CatalogueFile = super::read_json(&catalogue_file(state))?;
    file.models.into_iter().find(|entry| entry.id == id)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(0))
}

/// Whether `id` may become a model name in the user's config: the gateway's data is not trusted
/// to hold only sane text.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && !id.starts_with('/')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._:/@+-".contains(c))
}

/// The tier the picker suggests, from the output price per million tokens in micro-units of the
/// account's currency (AUD and USD are close enough for a suggestion the user may change):
/// under 1.50 basic, under 6 standard, under 20 strong, above that frontier.
pub(super) fn suggested_tier(output_micro_per_mtok: i64) -> Tier {
    if output_micro_per_mtok < 1_500_000 {
        Tier::Basic
    } else if output_micro_per_mtok < 6_000_000 {
        Tier::Standard
    } else if output_micro_per_mtok < 20_000_000 {
        Tier::Strong
    } else {
        Tier::Frontier
    }
}

/// The tags a row gets from a model's capabilities.
fn tags_of(entry: &ModelEntry) -> Vec<String> {
    let mut tags = Vec::new();
    if entry.capabilities.vision {
        tags.push("vision".to_string());
    }
    if entry.capabilities.reasoning {
        tags.push("reasoning".to_string());
    }
    if !entry.capabilities.tools {
        tags.push("no-tools".to_string());
    }
    tags
}

fn context_window_of(entry: &ModelEntry) -> Option<u32> {
    u32::try_from(entry.context_window)
        .ok()
        .filter(|window| *window > 0)
}

fn rfc3339(ms: u64) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(i64::try_from(ms).ok()?)
        .map(|time| time.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

/// One entry as a client shows it.
fn shown(entry: &ModelEntry, added: &[String]) -> CloudCatalogueModel {
    let spec = format!("{SPEC_PREFIX}{}", entry.id);
    let pricing = &entry.pricing;
    let show = |micro: i64| format_amount(pricing.currency, micro);
    CloudCatalogueModel {
        id: entry.id.clone(),
        added: added.contains(&spec),
        spec,
        owned_by: entry.owned_by.clone(),
        context_window: entry.context_window,
        max_output: entry.max_output,
        tools: entry.capabilities.tools,
        vision: entry.capabilities.vision,
        reasoning: entry.capabilities.reasoning,
        prompt_caching: entry.capabilities.prompt_caching,
        tags: tags_of(entry),
        suggested_tier: suggested_tier(pricing.output_micro_per_mtok)
            .as_str()
            .to_string(),
        pricing: CloudModelPricing {
            currency: pricing.currency.code().to_string(),
            price_version: pricing.price_version.clone(),
            input_micro_per_mtok: pricing.input_micro_per_mtok,
            cached_input_micro_per_mtok: pricing.cached_input_micro_per_mtok,
            output_micro_per_mtok: pricing.output_micro_per_mtok,
            reasoning_micro_per_mtok: pricing.reasoning_micro_per_mtok,
            input_display: show(pricing.input_micro_per_mtok),
            cached_input_display: show(pricing.cached_input_micro_per_mtok),
            output_display: show(pricing.output_micro_per_mtok),
            reasoning_display: show(pricing.reasoning_micro_per_mtok),
        },
        data_policy: entry
            .data_policy
            .iter()
            .map(|route| CloudRoutePolicy {
                provider: route.provider.clone(),
                trains_on_data: route.trains_on_data,
                retention_days: route.retention_days,
                zdr: route.zdr,
                regions: route.regions.clone(),
            })
            .collect(),
    }
}

/// The catalogue as a client shows it.
fn present(
    state: &DaemonState,
    file: Option<&CatalogueFile>,
    stale: bool,
    error: Option<String>,
) -> CloudCatalogueResult {
    let added: Vec<String> = state
        .settings()
        .models
        .catalog
        .iter()
        .map(|row| row.spec.clone())
        .collect();
    CloudCatalogueResult {
        signed_in: true,
        currency: file
            .and_then(|file| file.models.first())
            .map(|entry| entry.pricing.currency.code().to_string()),
        fetched_at: file.and_then(|file| rfc3339(file.fetched_at_ms)),
        stale,
        error,
        models: file
            .map(|file| {
                file.models
                    .iter()
                    .map(|entry| shown(entry, &added))
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// `GET /v1/models`, checked: only entries with a sane id, once each, up to [`MAX_MODELS`].
async fn fetch(state: &DaemonState, key: &ApiKey) -> Result<Vec<ModelEntry>, String> {
    let origin = gateway(state)?;
    let url = format!("{origin}{}", routes::MODELS);
    let (status, body) = with_key(http()?.get(&url), key).await?;
    if status != 200 {
        return Err(gateway_refusal(status));
    }
    let list: ModelList = serde_json::from_str(&body)
        .map_err(|_| "Imperium Cloud sent a model list this daemon cannot read".to_string())?;
    let mut seen = std::collections::HashSet::new();
    Ok(list
        .data
        .into_iter()
        .filter(|entry| valid_id(&entry.id) && seen.insert(entry.id.clone()))
        .take(MAX_MODELS)
        .collect())
}

/// `cloud.catalogue`.
pub(crate) async fn catalogue(
    state: Arc<DaemonState>,
    params: CloudCatalogueParams,
) -> Result<CloudCatalogueResult, ErrorObject> {
    // Signed out: no request, and no cache is shown.
    let Some(key) = stored_key(&state) else {
        return Ok(CloudCatalogueResult {
            signed_in: false,
            currency: None,
            fetched_at: None,
            stale: false,
            error: None,
            models: Vec::new(),
        });
    };
    let hint = key.to_string();
    let mut last_attempt = state.cloud().catalogue.lock().await;
    let cached: Option<CatalogueFile> =
        read_json::<CatalogueFile>(&catalogue_file(&state)).filter(|file| file.key_hint == hint);
    let now = now_ms();
    let gap_ms =
        u64::try_from(state.cloud().timing().catalogue_gap.as_millis()).unwrap_or(u64::MAX);
    let wanted = match &cached {
        None => true,
        // A time in the future (the clock moved back) is stale.
        Some(file) if file.fetched_at_ms > now => true,
        Some(file) => {
            let age = now - file.fetched_at_ms;
            age >= MAX_AGE_MS || (params.opened && age >= gap_ms)
        }
    };
    if !wanted {
        return Ok(present(&state, cached.as_ref(), false, None));
    }
    let gap = state.cloud().timing().catalogue_gap;
    if let Some(last) = last_attempt.as_ref()
        && last.key_hint == hint
        && last.at.elapsed() < gap
    {
        let stale = cached.is_some();
        return Ok(present(&state, cached.as_ref(), stale, last.error.clone()));
    }
    // Recorded before the fetch starts, so a caller whose future is dropped mid-fetch still
    // counts as an attempt; the outcome is filled in when it returns.
    *last_attempt = Some(Attempt {
        at: std::time::Instant::now(),
        key_hint: hint.clone(),
        error: None,
    });
    let outcome = fetch(&state, &key).await;
    if let (Some(attempt), Err(error)) = (last_attempt.as_mut(), &outcome) {
        attempt.error = Some(error.clone());
    }
    match outcome {
        Ok(models) => {
            let file = CatalogueFile {
                fetched_at_ms: now_ms(),
                key_hint: hint,
                models,
            };
            if let Err(error) = write_json(&catalogue_file(&state), &file) {
                tracing::warn!(%error, "could not cache the Imperium Cloud catalogue");
            }
            Ok(present(&state, Some(&file), false, None))
        }
        Err(error) => {
            let stale = cached.is_some();
            Ok(present(&state, cached.as_ref(), stale, Some(error)))
        }
    }
}

/// The row id a catalogue model gets: its model name when free, else the whole id, else numbered.
fn row_id(entry: &ModelEntry, taken: &[String]) -> String {
    let slug = |text: &str| {
        let slug: String = text
            .to_ascii_lowercase()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        slug.trim_matches('-').to_string()
    };
    let short = slug(entry.id.rsplit('/').next().unwrap_or(&entry.id));
    let whole = slug(&entry.id);
    for candidate in [short, whole.clone()] {
        if !candidate.is_empty() && !taken.contains(&candidate) {
            return candidate;
        }
    }
    let base = if whole.is_empty() {
        "model".to_string()
    } else {
        whole
    };
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|candidate| !taken.contains(candidate))
        .unwrap_or(base)
}

/// The `[[models.catalog]]` row for `entry` at `tier`.
fn catalog_row(entry: &ModelEntry, tier: Tier, id: String) -> Result<CatalogEntry, String> {
    let mut row = serde_json::json!({
        "id": id,
        "spec": format!("{SPEC_PREFIX}{}", entry.id),
        "location": "cloud",
        "tier": tier.as_str(),
        "tags": tags_of(entry),
    });
    if let Some(window) = context_window_of(entry) {
        row["context_window"] = window.into();
    }
    serde_json::from_value(row).map_err(|error| error.to_string())
}

/// `cloud.add_model`, after its gate: writes the catalogue model's row to the model table.
pub(crate) fn add_model(
    state: &DaemonState,
    params: &CloudAddModelParams,
) -> Result<CloudAddModelResult, ErrorObject> {
    let key = stored_key(state).ok_or_else(|| invalid(NOT_SIGNED_IN))?;
    let tier: Tier = params.tier.parse().map_err(invalid)?;
    let entry = read_json::<CatalogueFile>(&catalogue_file(state))
        .filter(|file| file.key_hint == key.to_string())
        .and_then(|file| file.models.into_iter().find(|entry| entry.id == params.id))
        .ok_or_else(|| {
            invalid("that model is not in the Imperium Cloud catalogue: open the picker again")
        })?;
    let spec = format!("{SPEC_PREFIX}{}", entry.id);
    let settings = state.settings();
    if let Some(row) = settings.models.catalog.iter().find(|row| row.spec == spec) {
        return Err(invalid(format!(
            "{spec} is already in the model table as {}",
            row.id
        )));
    }
    let taken: Vec<String> = settings
        .models
        .catalog
        .iter()
        .map(|row| row.id.clone())
        .collect();
    drop(settings);
    let row = catalog_row(&entry, tier, row_id(&entry, &taken)).map_err(internal)?;
    imperium_config::save_catalog_entry(state.paths(), &row, std::env::vars())
        .map_err(|error| invalid(format!("could not add {spec} to the model table: {error}")))?;
    crate::onboarding::apply_saved(state, |next, fresh| {
        next.models.catalog.clone_from(&fresh.models.catalog);
    })?;
    tracing::info!(
        model = %spec,
        tier = tier.as_str(),
        "the user added an Imperium Cloud model to the model table"
    );
    Ok(CloudAddModelResult {
        row_id: row.id,
        spec,
    })
}

#[cfg(test)]
#[path = "catalogue_tests.rs"]
mod tests;
