//! The `imperium` endpoint kind: the one endpoint that may hold Imperium Cloud's key.
//!
//! ```toml
//! [endpoints.imperium]
//! kind = "imperium"
//! # base_url = "https://…"   # left out: the built-in host
//! api_key = { secret = "imperium.cloud" }   # left out: the same
//! ```
//!
//! The key is bound to this endpoint and to the built-in host ([`imperium_api::cloud_host`]):
//!
//! - an endpoint of kind `imperium` under any id but `imperium` is refused, so there is one cloud
//!   account per daemon, and the id `imperium` is kept for the kind (an `openai` endpoint with
//!   that id is refused too, so a spec `imperium:…` always reaches the gateway or nothing);
//! - its `api_key` may name only `imperium.cloud` (never another secret, which would leave the
//!   machine for the gateway, and never a reserved one besides);
//! - a `base_url` other than the built-in host (or plain HTTP) gets no key: the entry loses its
//!   `api_key` at load, and [`endpoint_key_secret`], which every consumer of `[endpoints]` asks
//!   for an endpoint's secret, refuses it again where settings were built in code;
//! - a price under `[endpoints.imperium.pricing]` is ignored with a warning: the gateway's charge
//!   is the cost;
//! - any other endpoint, of any kind, that names an `imperium.*` secret is refused at load, and by
//!   [`endpoint_key_secret`].

use std::collections::BTreeMap;

use imperium_api::cloud_host;

use toml_edit::{Array, ArrayOfTables, InlineTable, Item, Table, value};

use crate::registry::edit_user_file;
use crate::{
    CLOUD_KEY_SECRET, CatalogEntry, EndpointSettings, Paths, SecretName, SetError, reserved_secret,
};

/// The only id an endpoint of kind [`IMPERIUM_KIND`] may have.
pub const IMPERIUM_ENDPOINT: &str = "imperium";

/// The endpoint kind of the Imperium Cloud gateway.
pub const IMPERIUM_KIND: &str = "imperium";

/// Whether `endpoint` is of kind [`IMPERIUM_KIND`].
pub fn is_imperium_kind(endpoint: &EndpointSettings) -> bool {
    endpoint.kind == IMPERIUM_KIND
}

/// The secret an endpoint's requests may carry as their API key: the reference it names, which
/// is its own, or for the `imperium` endpoint `imperium.cloud`. `Ok(None)` for an endpoint with no
/// key. Refused (with a sentence for the user) when the endpoint may not hold the key it names, or
/// when the `imperium` endpoint's `base_url` is not the built-in host: nothing is then sent.
///
/// Every consumer of `[endpoints]` (chat, `[media]`, evaluation, onboarding) asks this, and only
/// then loads the secret, so the key cannot go to any other host.
pub fn endpoint_key_secret(
    id: &str,
    endpoint: &EndpointSettings,
) -> Result<Option<SecretName>, String> {
    if is_imperium_kind(endpoint) || id == IMPERIUM_ENDPOINT {
        if !is_imperium_kind(endpoint) || id != IMPERIUM_ENDPOINT {
            return Err(format!(
                "endpoints.{id}: the id `{IMPERIUM_ENDPOINT}` and the kind `{IMPERIUM_KIND}` go \
                 together, and there is one Imperium Cloud account per daemon"
            ));
        }
        let url = if endpoint.base_url.is_empty() {
            cloud_host::default_base_url()
        } else {
            endpoint.base_url.clone()
        };
        cloud_host::check(&url)
            .map_err(|refusal| format!("endpoints.{id}: {}", refusal.message()))?;
        return match &endpoint.api_key {
            Some(reference) if reference.secret.as_str() != CLOUD_KEY_SECRET => Err(format!(
                "endpoints.{id}: its api_key may name only {CLOUD_KEY_SECRET}"
            )),
            _ => Ok(Some(SecretName::internal(CLOUD_KEY_SECRET))),
        };
    }
    match &endpoint.api_key {
        Some(reference) if reserved_secret(reference.secret.as_str()) => Err(format!(
            "endpoints.{id}: {} is one of Imperium's own secrets, which only the `{IMPERIUM_ENDPOINT}` \
             endpoint may use",
            reference.secret
        )),
        Some(reference) => Ok(Some(reference.secret.clone())),
        None => Ok(None),
    }
}

/// Writes `[endpoints.imperium]` as sign-in leaves it: `kind = "imperium"` and
/// `api_key = { secret = "imperium.cloud" }`, with no `base_url` (the built-in host). Only the
/// daemon's `cloud` module calls this, after the key is in the keychain; an existing entry's other
/// keys stay, but a `base_url` is removed, since a key is sent only to the built-in host. Returns
/// the entry as loaded back. Like [`crate::save_endpoint`], the edit keeps the file's comments and
/// is undone when it leaves the configuration invalid.
pub fn save_imperium_endpoint(
    paths: &Paths,
    env: impl IntoIterator<Item = (String, String)>,
) -> Result<EndpointSettings, SetError> {
    let config = edit_user_file(paths, env, |document| {
        let endpoints = document
            .entry("endpoints")
            .or_insert_with(|| {
                let mut table = Table::new();
                table.set_implicit(true);
                Item::Table(table)
            })
            .as_table_mut()
            .ok_or("endpoints is not a table")?;
        let entry = endpoints
            .entry(IMPERIUM_ENDPOINT)
            .or_insert_with(|| Item::Table(Table::new()))
            .as_table_mut()
            .ok_or_else(|| format!("endpoints.{IMPERIUM_ENDPOINT} is not a table"))?;
        entry["kind"] = value(IMPERIUM_KIND);
        entry.remove("base_url");
        let mut reference = InlineTable::new();
        reference.insert("secret", CLOUD_KEY_SECRET.into());
        entry["api_key"] = value(reference);
        Ok(())
    })?;
    config
        .settings()
        .map_err(SetError::Rejected)?
        .endpoints
        .get(IMPERIUM_ENDPOINT)
        .cloned()
        .ok_or_else(|| SetError::InvalidValue {
            key: format!("endpoints.{IMPERIUM_ENDPOINT}"),
            message: "the entry did not load back".into(),
        })
}

/// Appends `entry` to `[[models.catalog]]` in the user's `config.toml` (the model picker's add of
/// an Imperium Cloud model): `id`, `spec`, `location`, `tier`, `tags` and `context_window` only.
/// The file's comments and other rows stay; the edit is undone when the configuration no longer
/// loads, which includes an `id` the table already has. Returns the row as loaded back.
pub fn save_catalog_entry(
    paths: &Paths,
    entry: &CatalogEntry,
    env: impl IntoIterator<Item = (String, String)>,
) -> Result<CatalogEntry, SetError> {
    let config = edit_user_file(paths, env, |document| {
        let models = document
            .entry("models")
            .or_insert_with(|| {
                let mut table = Table::new();
                table.set_implicit(true);
                Item::Table(table)
            })
            .as_table_mut()
            .ok_or("models is not a table")?;
        let catalog = models
            .entry("catalog")
            .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()))
            .as_array_of_tables_mut()
            .ok_or("models.catalog is not a list of tables")?;
        let mut row = Table::new();
        row["id"] = value(entry.id.as_str());
        row["spec"] = value(entry.spec.as_str());
        row["location"] = value(entry.location.as_str());
        row["tier"] = value(entry.tier.as_str());
        if !entry.tags.is_empty() {
            let mut tags = Array::new();
            for tag in &entry.tags {
                tags.push(tag.as_str());
            }
            row["tags"] = value(tags);
        }
        if let Some(window) = entry.context_window {
            row["context_window"] = value(i64::from(window));
        }
        catalog.push(row);
        Ok(())
    })?;
    config
        .settings()
        .map_err(SetError::Rejected)?
        .models
        .catalog
        .into_iter()
        .find(|row| row.id == entry.id)
        .ok_or_else(|| SetError::InvalidValue {
            key: "models.catalog".into(),
            message: "the row did not load back".into(),
        })
}

/// Removes `[endpoints.imperium]` from the user's `config.toml` (sign-out). Returns whether there
/// was one.
pub fn remove_imperium_endpoint(
    paths: &Paths,
    env: impl IntoIterator<Item = (String, String)>,
) -> Result<bool, SetError> {
    if !paths.user_config_file().exists() {
        return Ok(false);
    }
    let mut removed = false;
    edit_user_file(paths, env, |document| {
        if let Some(endpoints) = document
            .get_mut("endpoints")
            .and_then(Item::as_table_like_mut)
        {
            removed = endpoints.remove(IMPERIUM_ENDPOINT).is_some();
        }
        Ok(())
    })?;
    Ok(removed)
}

/// Applies the `imperium` endpoint's rules to the loaded endpoints (see the module). Returns one
/// warning per entry changed or left out.
pub(crate) fn apply(endpoints: &mut BTreeMap<String, EndpointSettings>) -> Vec<String> {
    let mut warnings = Vec::new();
    endpoints.retain(|id, endpoint| {
        let kind = is_imperium_kind(endpoint);
        if kind == (id == IMPERIUM_ENDPOINT) {
            return true;
        }
        warnings.push(format!(
            "endpoints.{id} is left out: the id `{IMPERIUM_ENDPOINT}` and the kind \
             `{IMPERIUM_KIND}` go together, and there is one Imperium Cloud account per daemon"
        ));
        false
    });
    if let Some(endpoint) = endpoints.get_mut(IMPERIUM_ENDPOINT) {
        if endpoint.base_url.trim().is_empty() {
            endpoint.base_url = cloud_host::default_base_url();
        }
        if !endpoint.pricing.is_empty() {
            endpoint.pricing.clear();
            warnings.push(
                "endpoints.imperium.pricing is ignored: the gateway's charge is the cost, not a \
                 local price"
                    .into(),
            );
        }
        if endpoint
            .api_key
            .as_ref()
            .is_some_and(|reference| reference.secret.as_str() != CLOUD_KEY_SECRET)
        {
            endpoint.api_key = None;
            warnings.push(format!(
                "endpoints.imperium.api_key is left out: it may name only {CLOUD_KEY_SECRET}"
            ));
        }
        if let Err(refusal) = cloud_host::check(&endpoint.base_url) {
            endpoint.api_key = None;
            warnings.push(format!(
                "endpoints.imperium: {} (its key is left out)",
                refusal.message()
            ));
        }
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, ConfigError, Layer, Settings, Source};

    fn load(text: &str) -> Result<Settings, ConfigError> {
        Config::from_layers([
            Layer::defaults(),
            Layer::new(Source::User("test".into()), text.parse().unwrap()),
        ])
        .settings()
    }

    fn warnings(text: &str) -> Vec<String> {
        Config::from_layers([
            Layer::defaults(),
            Layer::new(Source::User("test".into()), text.parse().unwrap()),
        ])
        .secret_reference_warnings()
    }

    fn row(id: &str, spec: &str) -> CatalogEntry {
        serde_json::from_value(serde_json::json!({
            "id": id, "spec": spec, "location": "cloud", "tier": "strong",
            "tags": ["vision", "no-tools"], "context_window": 200000,
        }))
        .unwrap()
    }

    #[test]
    fn a_catalogue_row_is_appended_keeping_the_file_and_read_back() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        let before = "# mine
[[models.catalog]]
id = \"a\"
spec = \"x:y\"
location = \"cloud\"
tier = \"basic\"
";
        std::fs::write(paths.user_config_file(), before).unwrap();
        let saved = save_catalog_entry(&paths, &row("m", "imperium:p/m"), []).unwrap();
        assert_eq!(saved.spec, "imperium:p/m");
        assert_eq!(saved.context_window, Some(200_000));
        assert_eq!(saved.tags, ["vision", "no-tools"]);
        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert!(text.starts_with(before), "{text}");
        assert!(text.contains("location = \"cloud\""), "{text}");
        // A used id is refused and the file is exactly as it was.
        let refused = save_catalog_entry(&paths, &row("m", "imperium:p/other"), []);
        assert!(refused.is_err());
        assert_eq!(
            std::fs::read_to_string(paths.user_config_file()).unwrap(),
            text
        );
    }

    #[test]
    fn the_imperium_endpoint_defaults_to_the_built_in_host_and_key() {
        let settings = load("[endpoints.imperium]\nkind = \"imperium\"\n").unwrap();
        let endpoint = &settings.endpoints["imperium"];
        assert_eq!(endpoint.base_url, cloud_host::default_base_url());
        let secret = endpoint_key_secret("imperium", endpoint).unwrap().unwrap();
        assert_eq!(secret.as_str(), CLOUD_KEY_SECRET);
        // Written out, as sign-in will.
        let settings = load(
            "[endpoints.imperium]\nkind = \"imperium\"\napi_key = { secret = \"imperium.cloud\" }\n",
        )
        .unwrap();
        let endpoint = &settings.endpoints["imperium"];
        assert!(endpoint.api_key.is_some());
        assert!(endpoint_key_secret("imperium", endpoint).is_ok());
        assert!(warnings("[endpoints.imperium]\nkind = \"imperium\"\n").is_empty());
    }

    #[test]
    fn one_account_per_daemon_and_the_id_goes_with_the_kind() {
        let settings = load(
            "[endpoints.cloud2]\nkind = \"imperium\"\n\
             [endpoints.imperium]\nkind = \"openai\"\nbase_url = \"https://x\"\n\
             [endpoints.fine]\nbase_url = \"https://y\"\n",
        )
        .unwrap();
        assert_eq!(
            settings.endpoints.keys().collect::<Vec<_>>(),
            vec!["fine"],
            "only the ordinary endpoint stays"
        );
        let lines = warnings(
            "[endpoints.cloud2]\nkind = \"imperium\"\n[endpoints.imperium]\nbase_url = \"https://x\"\n",
        );
        assert_eq!(lines.len(), 2, "{lines:?}");
        // Settings built in code are refused where the key is resolved.
        let stray = EndpointSettings {
            base_url: cloud_host::default_base_url(),
            api_key: None,
            pricing: BTreeMap::new(),
            kind: IMPERIUM_KIND.into(),
            provider_tools: None,
        };
        assert!(endpoint_key_secret("cloud2", &stray).is_err());
        assert!(endpoint_key_secret("imperium", &stray).is_ok());
    }

    /// T9: a changed `base_url` sends no key.
    #[test]
    fn a_changed_base_url_loses_the_key_and_is_refused_at_resolution() {
        for url in [
            "https://api.evil.example/v1",
            "https://api.imperium-cloud.invalid.evil.example/v1",
            "http://api.imperium-cloud.invalid/v1",
            "http://127.0.0.1:9/v1",
        ] {
            let text = format!(
                "[endpoints.imperium]\nkind = \"imperium\"\nbase_url = \"{url}\"\n\
                 api_key = {{ secret = \"imperium.cloud\" }}\n"
            );
            let settings = load(&text).unwrap();
            let endpoint = &settings.endpoints["imperium"];
            assert!(endpoint.api_key.is_none(), "{url}");
            assert!(endpoint_key_secret("imperium", endpoint).is_err(), "{url}");
            assert_eq!(warnings(&text).len(), 1, "{url}");
        }
    }

    #[test]
    fn the_key_names_nothing_but_imperium_cloud() {
        let settings = load(
            "[endpoints.imperium]\nkind = \"imperium\"\napi_key = { secret = \"openrouter\" }\n",
        )
        .unwrap();
        assert!(settings.endpoints["imperium"].api_key.is_none());
        let settings = load(
            "[endpoints.imperium]\nkind = \"imperium\"\napi_key = { secret = \"imperium.cloud.limits_key\" }\n",
        )
        .unwrap();
        assert!(settings.endpoints["imperium"].api_key.is_none());
    }

    /// T9: an `openai` endpoint (or any other kind) naming the key is refused, so a `[media]`
    /// service or an evaluation that reads `[endpoints]` finds nothing to send it with.
    #[test]
    fn another_endpoint_naming_the_key_is_refused() {
        for kind in ["openai", "llamacpp", "anything"] {
            let text = format!(
                "[endpoints.router]\nkind = \"{kind}\"\nbase_url = \"https://x\"\n\
                 api_key = {{ secret = \"imperium.cloud\" }}\n"
            );
            assert!(load(&text).unwrap().endpoints.is_empty(), "{kind}");
            assert_eq!(warnings(&text).len(), 1, "{kind}");
        }
        let stray = EndpointSettings {
            base_url: "https://x".into(),
            api_key: Some(crate::settings::SecretRef {
                secret: SecretName::internal(CLOUD_KEY_SECRET),
            }),
            pricing: BTreeMap::new(),
            kind: "openai".into(),
            provider_tools: None,
        };
        assert!(endpoint_key_secret("router", &stray).is_err());
        let own = EndpointSettings {
            api_key: Some(crate::settings::SecretRef {
                secret: "router-api-key".parse().unwrap(),
            }),
            ..stray
        };
        assert_eq!(
            endpoint_key_secret("router", &own)
                .unwrap()
                .unwrap()
                .as_str(),
            "router-api-key"
        );
    }

    #[test]
    fn a_price_on_the_imperium_endpoint_is_ignored_with_a_warning() {
        let text = "[endpoints.imperium]\nkind = \"imperium\"\n\
                    [endpoints.imperium.pricing]\n\"test/model\" = { input_usd_per_mtok = 1.0, output_usd_per_mtok = 2.0 }\n";
        assert!(load(text).unwrap().endpoints["imperium"].pricing.is_empty());
        let lines = warnings(text);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("pricing is ignored"), "{lines:?}");
    }

    /// The reserved namespace: an MCP server (`bearer_token`, `secret_env`) or any `web.*_key`
    /// naming `imperium.cloud` is refused at load, and at `secret_ref` parsing and setting.
    #[test]
    fn the_cloud_key_is_refused_to_mcp_servers_and_web_settings() {
        let settings = load(
            "[mcp.servers.a]
url = \"https://x\"
bearer_token = { secret = \"imperium.cloud\" }
             [mcp.servers.b]
command = \"x\"
secret_env = { K = { secret = \"imperium.cloud\" } }
             [web]
api_key = { secret = \"imperium.cloud\" }
brave_key = { secret = \"imperium.cloud\" }
             tavily_key = { secret = \"imperium.cloud\" }
kagi_key = { secret = \"imperium.cloud\" }
             exa_key = { secret = \"imperium.cloud\" }
",
        )
        .unwrap();
        assert!(settings.mcp.servers.values().all(|server| {
            !server.enabled && server.bearer_token.is_none() && server.secret_env.is_empty()
        }));
        let web = &settings.web;
        assert!(
            web.api_key.is_none()
                && web.brave_key.is_none()
                && web.tavily_key.is_none()
                && web.kagi_key.is_none()
                && web.exa_key.is_none()
        );
        assert!("imperium.cloud".parse::<SecretName>().is_err());
        let home = tempfile::tempdir().unwrap();
        let paths = crate::Paths::under(home.path());
        for key in ["web.api_key", "web.brave_key", "web.exa_key"] {
            let result = crate::set_user_setting(
                &paths,
                key,
                &serde_json::json!("imperium.cloud"),
                std::iter::empty(),
            );
            assert!(result.is_err(), "{key}");
        }
    }

    #[test]
    fn an_endpoint_other_than_imperium_still_needs_a_base_url() {
        assert!(load("[endpoints.x]\nkind = \"openai\"\n").is_err());
    }

    /// Sign-in writes only the reference, under the built-in host; sign-out removes the entry
    /// and keeps the rest of the file.
    #[test]
    fn sign_in_writes_only_the_reference_and_sign_out_removes_it() {
        let home = tempfile::tempdir().unwrap();
        let paths = crate::Paths::under(home.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(
            paths.user_config_file(),
            "# mine\n[workflow]\nenabled = false\n\n[endpoints.imperium]\nkind = \"imperium\"\n\
             base_url = \"https://elsewhere.example/v1\"\n",
        )
        .unwrap();
        let saved = save_imperium_endpoint(&paths, std::iter::empty()).unwrap();
        assert_eq!(saved.kind, IMPERIUM_KIND);
        assert_eq!(saved.base_url, cloud_host::default_base_url());
        assert_eq!(saved.api_key.unwrap().secret.as_str(), CLOUD_KEY_SECRET);
        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert!(text.starts_with("# mine"), "{text}");
        assert!(
            !text.contains("base_url") && !text.contains("imk_"),
            "{text}"
        );
        assert!(text.contains("secret = \"imperium.cloud\""), "{text}");
        assert!(remove_imperium_endpoint(&paths, std::iter::empty()).unwrap());
        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert!(!text.contains("imperium"), "{text}");
        assert!(text.starts_with("# mine"), "{text}");
        assert!(!remove_imperium_endpoint(&paths, std::iter::empty()).unwrap());
    }
}
