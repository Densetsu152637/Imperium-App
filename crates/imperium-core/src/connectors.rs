//! Connectors: the `mcp.*` methods behind the app's connector browser. MCP servers are
//! `[mcp.servers.<name>]` entries in the user's `config.toml`, written with `imperium-config`
//! (comments kept, secrets only as references); secret values go to the daemon's secret store.
//! The catalogue of servers to browse is data: `catalog/connectors.json`, built in, extended or
//! overridden by id from `<config>/connectors.json`.

use imperium_api::time::unix_ms;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_config::{
    McpServerSettings, Paths, SecretName, SecretRef, SecretStore, SetError, Settings,
};
use imperium_mcp::oauth::{CredentialStore, OAuthSource};
use imperium_mcp::{McpServers, NEEDS_SIGN_IN};
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::{
    CatalogServer, McpCatalogResult, McpInstallParams, McpRemoveParams, McpRemoveResult,
    McpSaveParams, McpSaveResult, McpServerConfig, McpServerInfo, McpSetEnabledParams, McpStatus,
    McpTestParams,
};
use serde::Deserialize;

use crate::state::DaemonState;

mod listing;
mod oauth;
pub(crate) use listing::{list, list_with_runtime};
pub(crate) use oauth::{login, logout};

/// The built-in catalogue.
const BUILT_IN: &str = include_str!("../catalog/connectors.json");

/// How long a connection test may take, including a first `npx` or `uvx` download.
const TEST_TIMEOUT: Duration = Duration::from_secs(90);

/// A sign-in waiting for the user's browser.
#[derive(Debug)]
struct SignIn {
    id: u64,
    task: tokio::task::JoinHandle<()>,
}

/// The last test result for each server, by name, and the OAuth sign-ins in progress.
#[derive(Debug, Default)]
pub struct StatusCache {
    pub(crate) runtime: imperium_mcp::McpRuntime,
    statuses: Mutex<HashMap<String, McpStatus>>,
    sign_ins: Mutex<HashMap<String, SignIn>>,
    next_sign_in: AtomicU64,
    /// One token source per server for the life of the daemon, so a refresh in one session
    /// cannot race a refresh in another over a rotating refresh token.
    sources: Mutex<HashMap<String, Arc<OAuthSource>>>,
    /// Whether a server has a sign-in stored, kept for a few seconds: the list is polled while a
    /// sign-in waits and each answer would otherwise read the keychain several times per server.
    signed_in: Mutex<HashMap<String, (std::time::Instant, bool)>>,
}

/// How long a "signed in" answer for `mcp.list` is reused.
const SIGNED_IN_TTL: Duration = Duration::from_secs(5);

impl StatusCache {
    fn get(&self, name: &str) -> Option<McpStatus> {
        self.lock().get(name).cloned()
    }

    fn set(&self, name: &str, status: McpStatus) {
        self.lock().insert(name.to_string(), status);
    }

    fn forget(&self, name: &str) {
        self.lock().remove(name);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, McpStatus>> {
        self.statuses
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn sign_ins(&self) -> std::sync::MutexGuard<'_, HashMap<String, SignIn>> {
        self.sign_ins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The shared token source of `name`.
    pub(crate) fn oauth_source(
        &self,
        name: &str,
        secrets: &Arc<dyn SecretStore>,
    ) -> Arc<OAuthSource> {
        let mut sources = self
            .sources
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(sources.entry(name.to_string()).or_insert_with(|| {
            let store: Arc<dyn CredentialStore> =
                Arc::new(crate::mcp::KeychainCredentials(Arc::clone(secrets)));
            Arc::new(OAuthSource::new(name, store))
        }))
    }

    fn drop_source(&self, name: &str) {
        self.sources
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(name);
    }

    /// `check()`'s answer for `name`, reused for [`SIGNED_IN_TTL`].
    fn signed_in(&self, name: &str, check: impl FnOnce() -> bool) -> bool {
        let mut cache = self
            .signed_in
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((at, answer)) = cache.get(name)
            && at.elapsed() < SIGNED_IN_TTL
        {
            return *answer;
        }
        let answer = check();
        cache.insert(name.to_string(), (std::time::Instant::now(), answer));
        answer
    }

    fn forget_signed_in(&self, name: &str) {
        self.signed_in
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(name);
    }

    fn signing_in(&self, name: &str) -> bool {
        self.sign_ins().contains_key(name)
    }

    /// Runs `work` (a sign-in waiting for the browser) as the server's sign-in, replacing and
    /// cancelling an earlier one. `work` is given the id to pass to [`StatusCache::end_sign_in`].
    fn start_sign_in<F>(&self, name: &str, work: impl FnOnce(u64) -> F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let id = self.next_sign_in.fetch_add(1, Ordering::Relaxed);
        // The map stays locked until the task is registered, so a task that ends at once finds
        // its own entry to remove.
        let mut sign_ins = self.sign_ins();
        let task = tokio::spawn(work(id));
        if let Some(replaced) = sign_ins.insert(name.to_string(), SignIn { id, task }) {
            replaced.task.abort();
        }
    }

    /// Removes the sign-in `id` of `name`, unless another has replaced it.
    fn end_sign_in(&self, name: &str, id: u64) {
        let mut sign_ins = self.sign_ins();
        if sign_ins.get(name).is_some_and(|current| current.id == id) {
            sign_ins.remove(name);
        }
    }

    /// Cancels a sign-in waiting for the browser; whether there was one.
    fn cancel_sign_in(&self, name: &str) -> bool {
        match self.sign_ins().remove(name) {
            Some(sign_in) => {
                sign_in.task.abort();
                true
            }
            None => false,
        }
    }
}

/// The settings in the user's config file now (with the environment, no project), or `None`
/// when there is no user file or it does not load.
pub(crate) fn saved_settings(paths: &Paths) -> Option<Settings> {
    if !paths.user_config_file().exists() {
        return None;
    }
    imperium_config::load(paths, None, std::env::vars())
        .and_then(|config| config.settings())
        .ok()
}

fn current(state: &DaemonState) -> Result<Settings, ErrorObject> {
    imperium_config::load(state.paths(), None, std::env::vars())
        .and_then(|config| config.settings())
        .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error.to_string()))
}

fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message.into())
}

fn set_error(error: SetError) -> ErrorObject {
    let code = match error {
        SetError::Write { .. } => codes::INTERNAL_ERROR,
        _ => codes::INVALID_PARAMS,
    };
    ErrorObject::new(code, error.to_string())
}

// ---- mcp.list ----

fn secret_refs(server: &McpServerSettings) -> impl Iterator<Item = &SecretRef> {
    server
        .secret_env
        .values()
        .chain(server.bearer_token.as_ref())
        .chain(
            server
                .oauth
                .as_ref()
                .and_then(|oauth| oauth.client_secret.as_ref()),
        )
}

fn info(state: &DaemonState, name: &str, server: &McpServerSettings) -> McpServerInfo {
    let missing_secrets: Vec<String> = secret_refs(server)
        .filter(|reference| matches!(state.secrets().load(&reference.secret), Ok(None)))
        .map(|reference| reference.secret.to_string())
        .collect();
    let mut status = state
        .connector_status()
        .get(name)
        .unwrap_or_else(|| McpStatus {
            state: "untested".into(),
            tools: Vec::new(),
            error: None,
            checked_at: None,
            missing_secrets: Vec::new(),
            sign_in: None,
            needs_scope: None,
        });
    if !server.enabled {
        status.state = "disabled".into();
    }
    status.missing_secrets = missing_secrets;
    status.sign_in = sign_in_state(state, name, server, &status);
    status.needs_scope = match status.sign_in.as_deref() {
        Some("signed_in") => state
            .connector_status()
            .oauth_source(name, state.secrets())
            .needed_scope(),
        _ => None,
    };
    McpServerInfo {
        name: name.to_string(),
        config: to_wire(server),
        status,
        builtin: false,
        builtin_state: None,
    }
}

/// Where a remote server's OAuth sign-in stands, or `None` for a server that takes none.
fn sign_in_state(
    state: &DaemonState,
    name: &str,
    server: &McpServerSettings,
    status: &McpStatus,
) -> Option<String> {
    let url = server.url.as_deref()?;
    if server.bearer_token.is_some()
        || server
            .headers
            .keys()
            .any(|header| header.eq_ignore_ascii_case("authorization"))
    {
        return None;
    }
    if state.connector_status().signing_in(name) {
        return Some("signing_in".into());
    }
    let store = crate::mcp::KeychainCredentials(Arc::clone(state.secrets()));
    let signed_in = state.connector_status().signed_in(name, || {
        imperium_mcp::oauth::is_signed_in(&store, name, url)
    });
    if signed_in {
        return Some("signed_in".into());
    }
    if status
        .error
        .as_deref()
        .is_some_and(|error| error.contains(NEEDS_SIGN_IN))
    {
        return Some("needs_sign_in".into());
    }
    None
}

mod wire;
use wire::{from_wire, secret_ref, to_wire};

/// Every secret `server` names (its bearer token, `secret_env` and client secret) is its own: an
/// `mcp.<name>.…` secret, or a reference the saved server already had (one the user wrote in
/// their own file). Anything else is refused, so a connector saved over the protocol never names
/// another owner's secret, which its URL or command would carry away; the configuration's own
/// rule ([`imperium_config::foreign_reference`]) still applies to what is kept.
fn own_references(
    name: &str,
    server: &McpServerSettings,
    existing: Option<&McpServerSettings>,
) -> Result<(), ErrorObject> {
    let references = |server: &McpServerSettings| -> Vec<SecretName> {
        secret_refs(server)
            .map(|reference| reference.secret.clone())
            .collect()
    };
    let had = existing.map(references).unwrap_or_default();
    for secret in references(server) {
        if let Some(why) = imperium_config::foreign_reference(
            imperium_config::SecretUser::Connector(name),
            &secret,
        ) {
            return Err(invalid(why));
        }
        if !imperium_config::connector_owns(name, secret.as_str()) && !had.contains(&secret) {
            return Err(invalid(format!(
                "{secret} is not {name}'s secret: a connector names only its own secrets, mcp.{name}.…"
            )));
        }
    }
    Ok(())
}

// ---- mcp.save, mcp.install, mcp.set_enabled, mcp.remove ----

/// `mcp.save`.
pub(crate) fn save(
    state: &DaemonState,
    params: McpSaveParams,
) -> Result<McpSaveResult, ErrorObject> {
    if !imperium_config::valid_server_name(&params.name) {
        return Err(invalid(format!(
            "{:?} cannot name a server: use up to {} lowercase letters, digits, '_' or '-'",
            params.name,
            imperium_config::MAX_SERVER_NAME
        )));
    }
    let mut server = from_wire(&params.config)?;
    let saved = current(state)?;
    // `mcp.<name>.…` secrets are matched with `_` and `-` alike, so two servers whose names
    // differ only there would own each other's secrets.
    let spelled = |name: &str| name.replace('_', "-");
    if let Some(other) = saved
        .mcp
        .servers
        .keys()
        .find(|other| *other != &params.name && spelled(other) == spelled(&params.name))
    {
        return Err(invalid(format!(
            "{:?} cannot name a server: it is {other:?} with '_' and '-' swapped, and the two \
             would share their secrets",
            params.name
        )));
    }
    let existing = saved.mcp.servers.get(&params.name).cloned();
    let client_secret = params
        .config
        .oauth
        .as_ref()
        .and_then(|oauth| oauth.client_secret.as_deref())
        .filter(|value| !value.is_empty());
    // The client the file names now; its secret stays only with the same client id.
    let client = existing.as_ref().and_then(|server| server.oauth.clone());
    let mut new_client_secret = None;
    if let Some(oauth) = &mut server.oauth {
        let kept = client
            .as_ref()
            .filter(|client| client.client_id == oauth.client_id)
            .and_then(|client| client.client_secret.clone());
        oauth.client_secret = match client_secret {
            Some(value) => {
                let own = kept.filter(|reference| {
                    imperium_config::connector_owns(&params.name, reference.secret.as_str())
                });
                let reference = match own {
                    Some(reference) => reference,
                    None => secret_ref(
                        &format!("mcp.{}.oauth-client-secret", params.name).replace('_', "-"),
                    )?,
                };
                new_client_secret = Some((reference.secret.clone(), value));
                Some(reference)
            }
            None => kept,
        };
    }
    own_references(&params.name, &server, existing.as_ref())?;
    // Another client id (or none) ends the sign-in made with the old one.
    let client_changed = existing.is_some()
        && client.as_ref().map(|client| &client.client_id)
            != server.oauth.as_ref().map(|oauth| &oauth.client_id);
    if params.create && existing.is_some() {
        return Err(invalid(format!(
            "a connector named {} already exists",
            params.name
        )));
    }
    // Sampling and the read-only marks are set in the config file only; saving from the form
    // keeps them.
    if let Some(existing) = existing {
        server.sampling = existing.sampling;
        server.read_only_tools = existing.read_only_tools;
    }
    server.validate_limits(&params.name).map_err(invalid)?;
    server.validate_oauth(&params.name).map_err(invalid)?;
    // Secrets are stored first, so the saved server never refers to a secret that was refused.
    let mut secrets = Vec::new();
    for (name, value) in &params.secrets {
        let reference = secret_ref(name)?;
        if !imperium_config::connector_owns(&params.name, name)
            || imperium_config::reserved_secret(name)
        {
            return Err(invalid(format!(
                "secret {name} is not {server}'s to store: a connector stores only its own secrets, named mcp.{server}.…",
                server = params.name
            )));
        }
        if value.is_empty() {
            return Err(invalid(format!("secret {name} is empty")));
        }
        secrets.push((reference.secret, value.as_str()));
    }
    secrets.extend(new_client_secret);
    for (name, value) in secrets {
        state.secrets().store(&name, value).map_err(|error| {
            crate::rpc::errors::secret_failure(&error, "could not store the secret")
        })?;
    }
    let save = if params.config.limits.is_some() {
        imperium_config::save_mcp_server
    } else {
        imperium_config::save_mcp_server_preserving_limits
    };
    let saved = save(state.paths(), &params.name, &server, std::env::vars()).map_err(set_error)?;
    if client_changed {
        forget_sign_in(state, &params.name);
        // A replaced client secret nothing names any more goes with its client.
        let old = client
            .and_then(|client| client.client_secret)
            .filter(|old| {
                imperium_config::connector_owns(&params.name, old.secret.as_str())
                    && !secret_refs(&saved).any(|kept| kept.secret == old.secret)
            });
        if let Some(old) = old
            && !state.secrets().read_only()
            && let Err(error) = state.secrets().delete(&old.secret)
        {
            tracing::warn!(secret = %old.secret, %error, "could not delete a connector's secret");
        }
    }
    state.connector_status().forget(&params.name);
    state.connector_status().runtime.forget(&params.name);
    tracing::info!(server = %params.name, "a client saved an MCP server in the user config");
    Ok(McpSaveResult {
        server: info(state, &params.name, &saved),
    })
}

/// `mcp.install`: a catalogue entry, filled in and saved under a new name.
pub(crate) fn install(
    state: &DaemonState,
    params: McpInstallParams,
) -> Result<McpSaveResult, ErrorObject> {
    save(state, plan_install(state, params)?)
}

/// What `mcp.install` would save: the catalogue entry filled in, with the secrets it stores.
pub(crate) fn plan_install(
    state: &DaemonState,
    params: McpInstallParams,
) -> Result<McpSaveParams, ErrorObject> {
    let catalog = catalog(state);
    let entry = catalog
        .entries
        .iter()
        .find(|entry| entry.id == params.catalog_id)
        .ok_or_else(|| {
            invalid(format!(
                "no connector {:?} in the catalogue",
                params.catalog_id
            ))
        })?;
    let name = params
        .name
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| entry.id.clone());
    let (config, secrets) = expand(entry, &name, &params.values).map_err(invalid)?;
    Ok(McpSaveParams {
        name,
        config,
        secrets,
        create: true,
    })
}

/// `mcp.set_enabled`.
pub(crate) fn set_enabled(
    state: &DaemonState,
    params: McpSetEnabledParams,
) -> Result<McpSaveResult, ErrorObject> {
    let saved = imperium_config::set_mcp_server_enabled(
        state.paths(),
        &params.name,
        params.enabled,
        std::env::vars(),
    )
    .map_err(set_error)?;
    Ok(McpSaveResult {
        server: info(state, &params.name, &saved),
    })
}

/// `mcp.remove`.
pub(crate) fn remove(
    state: &DaemonState,
    params: McpRemoveParams,
) -> Result<McpRemoveResult, ErrorObject> {
    let removed = imperium_config::remove_mcp_server(state.paths(), &params.name, std::env::vars())
        .map_err(set_error)?;
    state.connector_status().forget(&params.name);
    state.connector_status().runtime.forget(&params.name);
    let Some(secrets) = removed else {
        return Ok(McpRemoveResult { removed: false });
    };
    // A removed server's sign-in goes with it: its tokens are not kept for a server that is gone.
    forget_sign_in(state, &params.name);
    if params.forget_secrets && state.secrets().read_only() {
        // Docker secrets are the stack's files, not the daemon's: the server is removed from the
        // config and its secret files are left for the operator to remove.
        tracing::info!(server = %params.name, "the removed server's secrets are Docker secrets and were left in place");
    } else if params.forget_secrets {
        for reference in secrets {
            if let Err(error) = state.secrets().delete(&reference.secret) {
                tracing::warn!(secret = %reference.secret, %error, "could not delete a connector's secret");
            }
        }
    }
    tracing::info!(server = %params.name, "a client removed an MCP server from the user config");
    Ok(McpRemoveResult { removed: true })
}

/// Ends `name`'s sign-in: cancels one in progress, forgets what is stored, and revokes the token
/// where the authorization server allows.
fn forget_sign_in(state: &DaemonState, name: &str) {
    state.connector_status().cancel_sign_in(name);
    let source = state.connector_status().oauth_source(name, state.secrets());
    state.connector_status().drop_source(name);
    state.connector_status().forget_signed_in(name);
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        // Under the source's refresh lock, so a refresh in flight cannot store tokens
        // afterwards.
        let name = name.to_string();
        runtime.spawn(async move {
            match source.forget_for_removal().await {
                Ok(Some(revocation)) => revocation.send().await,
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(server = %name, %error, "could not delete a connector's sign-in");
                }
            }
        });
    } else {
        let store = crate::mcp::KeychainCredentials(Arc::clone(state.secrets()));
        if let Err(error) = imperium_mcp::oauth::forget_for_removal(&store, name) {
            tracing::warn!(server = %name, %error, "could not delete a connector's sign-in");
        }
    }
}

// ---- mcp.test ----

/// `mcp.test`: connects to the server as a session would, lists its tools, then stops it.
pub(crate) async fn test(
    state: Arc<DaemonState>,
    params: McpTestParams,
) -> Result<McpStatus, ErrorObject> {
    {
        let settings = current(&state)?;
        let server = settings
            .mcp
            .servers
            .get(&params.name)
            .ok_or_else(|| invalid(format!("no connector named {}", params.name)))?;
        let spec = crate::mcp::configured(&params.name, server, &|name: &SecretName| {
            state.secrets().load(name)
        });
        let outcome = match spec {
            Err(reason) => Err(reason),
            Ok(spec) => {
                let auths = crate::mcp::token_sources(
                    std::slice::from_ref(&spec),
                    state.secrets(),
                    state.connector_status(),
                );
                match tokio::time::timeout(
                    TEST_TIMEOUT,
                    McpServers::connect_with(vec![spec], auths),
                )
                .await
                {
                    Err(_) => Err(format!(
                        "no answer within {} seconds",
                        TEST_TIMEOUT.as_secs()
                    )),
                    Ok((servers, failed)) => match failed.into_iter().next() {
                        Some(failed) => Err(failed.reason),
                        None => Ok(servers.tools().map(|tool| tool.name.clone()).collect()),
                    },
                }
            }
        };
        let status = match outcome {
            Ok(tools) => McpStatus {
                state: "connected".into(),
                tools,
                error: None,
                checked_at: Some(unix_ms()),
                missing_secrets: Vec::new(),
                sign_in: None,
                needs_scope: None,
            },
            Err(error) => McpStatus {
                state: "error".into(),
                tools: Vec::new(),
                error: Some(error),
                checked_at: Some(unix_ms()),
                missing_secrets: Vec::new(),
                sign_in: None,
                needs_scope: None,
            },
        };
        state.connector_status().set(&params.name, status);
        Ok(info(&state, &params.name, server).status)
    }
}

// ---- mcp.catalog ----

#[derive(Deserialize)]
struct CatalogFile {
    entries: Vec<CatalogServer>,
}

/// `mcp.catalog`: the built-in entries, then the user's file (same id replaces, new ids add).
pub(crate) fn catalog(state: &DaemonState) -> McpCatalogResult {
    let file = state.paths().config_dir().join("connectors.json");
    let mut problems = Vec::new();
    let mut entries = serde_json::from_str::<CatalogFile>(BUILT_IN)
        .expect("the built-in catalogue is valid (covered by tests)")
        .entries;
    match std::fs::read_to_string(&file) {
        Ok(text) => match serde_json::from_str::<CatalogFile>(&text) {
            Ok(extra) => {
                for entry in extra.entries {
                    match entries.iter_mut().find(|existing| existing.id == entry.id) {
                        Some(existing) => *existing = entry,
                        None => entries.push(entry),
                    }
                }
            }
            Err(error) => problems.push(format!("{}: {error}", file.display())),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => problems.push(format!("{}: {error}", file.display())),
    }
    McpCatalogResult {
        entries,
        override_file: file.display().to_string(),
        problems,
    }
}

/// Fills a catalogue entry's templates with `values`, giving the server's settings and the
/// secrets to store (secret name to value).
fn expand(
    entry: &CatalogServer,
    name: &str,
    values: &BTreeMap<String, String>,
) -> Result<(McpServerConfig, BTreeMap<String, String>), String> {
    let mut filled = BTreeMap::new();
    for field in &entry.fields {
        let value = values
            .get(&field.id)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .or_else(|| field.default.clone())
            .unwrap_or_default();
        if field.required && value.is_empty() {
            return Err(format!("{} is required", field.label));
        }
        filled.insert(field.id.as_str(), (field.kind.as_str(), value));
    }
    // A whole-value `{{field}}` reference, if `text` is one.
    let whole = |text: &str| {
        let id = text.strip_prefix("{{")?.strip_suffix("}}")?.trim();
        filled.get_key_value(id).map(|(id, field)| (*id, field))
    };
    let substitute = |text: &str| -> Result<String, String> {
        let mut out = text.to_string();
        for (id, (kind, value)) in &filled {
            let pattern = format!("{{{{{id}}}}}");
            if out.contains(&pattern) {
                if *kind == "secret" {
                    return Err(format!(
                        "catalogue entry {}: secret field {id} must be a whole env value or bearer",
                        entry.id
                    ));
                }
                out = out.replace(&pattern, value);
            }
        }
        Ok(out)
    };
    let mut secrets = BTreeMap::new();
    let mut secret_name = |id: &str, value: &str| -> Result<String, String> {
        let secret = format!("mcp.{name}.{id}").replace('_', "-");
        secret
            .parse::<SecretName>()
            .map_err(|error| error.to_string())?;
        secrets.insert(secret.clone(), value.to_string());
        Ok(secret)
    };

    let mut args = Vec::new();
    for arg in &entry.args {
        match whole(arg) {
            Some((_, ("path_list", value))) => {
                args.extend(
                    value
                        .lines()
                        .map(str::trim)
                        .filter(|line| !line.is_empty())
                        .map(str::to_string),
                );
            }
            Some((id, ("secret", _))) => {
                return Err(format!(
                    "catalogue entry {}: secret field {id} cannot be an argument",
                    entry.id
                ));
            }
            Some((_, (_, value))) if value.is_empty() => {}
            _ => args.push(substitute(arg)?),
        }
    }
    let mut env = BTreeMap::new();
    let mut secret_env = BTreeMap::new();
    for (key, template) in &entry.env {
        match whole(template) {
            Some((id, ("secret", value))) => {
                if !value.is_empty() {
                    secret_env.insert(key.clone(), secret_name(id, value)?);
                }
            }
            _ => {
                let value = substitute(template)?;
                if !value.is_empty() {
                    env.insert(key.clone(), value);
                }
            }
        }
    }
    let mut headers = BTreeMap::new();
    for (key, template) in &entry.headers {
        let value = substitute(template)?;
        if !value.is_empty() {
            headers.insert(key.clone(), value);
        }
    }
    let bearer_secret = match entry
        .bearer
        .as_deref()
        .map(|bearer| (bearer, whole(bearer)))
    {
        None => None,
        Some((_, Some((id, ("secret", value))))) => (!value.is_empty())
            .then(|| secret_name(id, value))
            .transpose()?,
        Some((bearer, _)) => {
            return Err(format!(
                "catalogue entry {}: bearer {bearer:?} must name a secret field",
                entry.id
            ));
        }
    };
    let url = entry.url.as_deref().map(substitute).transpose()?;
    Ok((
        McpServerConfig {
            command: entry.command.clone(),
            args,
            env,
            secret_env,
            url,
            headers,
            bearer_secret,
            allow: Vec::new(),
            enabled: true,
            timeout_s: None,
            limits: None,
            catalog: Some(entry.id.clone()),
            oauth: None,
        },
        secrets,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn built_in() -> Vec<CatalogServer> {
        serde_json::from_str::<CatalogFile>(BUILT_IN)
            .unwrap()
            .entries
    }

    #[test]
    fn agents_of_disabled_plugins_are_not_listed() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["on", "off"] {
            let root = dir.path().join(name);
            std::fs::create_dir_all(root.join(".claude-plugin")).unwrap();
            std::fs::write(
                root.join(".claude-plugin/plugin.json"),
                format!(r#"{{"name": "{name}"}}"#),
            )
            .unwrap();
        }
        let (plugins, problems) = imperium_extensions::plugins::discover(
            &[dir.path().to_path_buf()],
            Duration::from_secs(5),
            &[],
        );
        assert!(problems.is_empty(), "{problems:?}");
        let folders = listing::agent_folders(
            &plugins,
            &["off".to_string()],
            std::path::Path::new("config"),
        );
        let origins: Vec<&str> = folders
            .iter()
            .map(|folder| folder.origin.as_str())
            .collect();
        assert_eq!(origins, ["plugin:on", "user"]);
    }

    #[test]
    fn the_built_in_catalogue_is_valid() {
        let entries = built_in();
        assert!(entries.len() >= 8);
        let mut ids = std::collections::BTreeSet::new();
        for entry in &entries {
            assert!(ids.insert(&entry.id), "{} twice", entry.id);
            assert!(
                imperium_config::valid_server_name(&entry.id),
                "{}",
                entry.id
            );
            assert!(
                entry.command.is_some() != entry.url.is_some(),
                "{}: one of command or url",
                entry.id
            );
            for field in &entry.fields {
                assert!(
                    ["text", "secret", "path", "path_list", "url"].contains(&field.kind.as_str()),
                    "{}.{}",
                    entry.id,
                    field.id
                );
            }
            // Every entry expands with placeholder values for its required fields.
            let values = entry
                .fields
                .iter()
                .map(|field| (field.id.clone(), "x".to_string()))
                .collect();
            expand(entry, &entry.id, &values).unwrap_or_else(|error| panic!("{error}"));
        }
        for wanted in [
            "filesystem",
            "git",
            "github",
            "fetch",
            "memory",
            "postgres",
            "slack",
            "brave-search",
        ] {
            assert!(ids.contains(&wanted.to_string()), "{wanted}");
        }
    }

    #[test]
    fn expansion_fills_templates_and_moves_secrets_to_references() {
        let entries = built_in();
        let get = |id: &str| entries.iter().find(|entry| entry.id == id).unwrap();

        let values = BTreeMap::from([("folders".to_string(), "C:/a\n\n C:/b ".to_string())]);
        let (config, secrets) = expand(get("filesystem"), "files", &values).unwrap();
        assert_eq!(
            config.args,
            [
                "-y",
                "@modelcontextprotocol/server-filesystem",
                "C:/a",
                "C:/b"
            ]
        );
        assert!(secrets.is_empty());
        assert_eq!(config.catalog.as_deref(), Some("filesystem"));

        let values = BTreeMap::from([
            ("bot_token".to_string(), "xoxb-1".to_string()),
            ("team_id".to_string(), "T1".to_string()),
        ]);
        let (config, secrets) = expand(get("slack"), "slack", &values).unwrap();
        assert_eq!(
            config.env,
            BTreeMap::from([("SLACK_TEAM_ID".into(), "T1".into())])
        );
        assert_eq!(
            config.secret_env,
            BTreeMap::from([("SLACK_BOT_TOKEN".into(), "mcp.slack.bot-token".into())])
        );
        assert_eq!(
            secrets,
            BTreeMap::from([("mcp.slack.bot-token".into(), "xoxb-1".into())])
        );

        let values = BTreeMap::from([("token".to_string(), "pat".to_string())]);
        let (config, secrets) = expand(get("github"), "gh", &values).unwrap();
        assert_eq!(config.bearer_secret.as_deref(), Some("mcp.gh.token"));
        assert!(config.url.is_some() && config.command.is_none());
        assert_eq!(secrets["mcp.gh.token"], "pat");

        // Optional empty fields are left out; required ones are refused.
        let (config, _) = expand(get("memory"), "memory", &BTreeMap::new()).unwrap();
        assert!(config.env.is_empty());
        let error = expand(get("slack"), "slack", &BTreeMap::new()).unwrap_err();
        assert!(error.contains("required"), "{error}");
    }

    #[test]
    fn saving_from_the_form_keeps_the_files_sampling_and_new_servers_start_without_it() {
        use imperium_config::{Config, Layer};
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let home = tempfile::tempdir().unwrap();
        let state = DaemonState::new(Paths::under(home.path()), settings, None);
        let by_hand = McpServerSettings {
            command: Some("docs".into()),
            sampling: true,
            read_only_tools: vec!["lookup".into()],
            limits: Some(imperium_config::NamedLimits {
                memory_mb: Some(128),
                processes: None,
            }),
            ..McpServerSettings::default()
        };
        imperium_config::save_mcp_server(&Paths::under(home.path()), "docs", &by_hand, []).unwrap();
        let params = |name: &str, create: bool| McpSaveParams {
            name: name.into(),
            config: McpServerConfig {
                command: Some("docs-v2".into()),
                args: Vec::new(),
                env: BTreeMap::new(),
                secret_env: BTreeMap::new(),
                url: None,
                headers: BTreeMap::new(),
                bearer_secret: None,
                allow: Vec::new(),
                enabled: true,
                timeout_s: None,
                limits: None,
                catalog: None,
                oauth: None,
            },
            secrets: BTreeMap::new(),
            create,
        };
        save(&state, params("docs", false)).unwrap();
        let servers = current(&state).unwrap().mcp.servers;
        assert_eq!(servers["docs"].command.as_deref(), Some("docs-v2"));
        assert!(servers["docs"].sampling, "the form does not switch it off");
        assert_eq!(servers["docs"].read_only_tools, ["lookup"]);
        assert_eq!(
            servers["docs"].limits.as_ref().unwrap().memory_mb,
            Some(128)
        );

        let mut clear = params("docs", false);
        clear.config.limits = Some(None);
        let row = save(&state, clear).unwrap().server;
        assert_eq!(row.config.limits, None);
        assert!(
            current(&state).unwrap().mcp.servers["docs"]
                .limits
                .is_none()
        );

        save(&state, params("fresh", true)).unwrap();
        assert!(!current(&state).unwrap().mcp.servers["fresh"].sampling);
    }

    #[test]
    fn a_saved_client_secret_stays_in_the_keychain_and_goes_with_its_client() {
        use imperium_config::{Config, Layer, MemorySecrets};
        use imperium_protocol::methods::McpOAuthConfig;
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let home = tempfile::tempdir().unwrap();
        let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecrets::default());
        let state = DaemonState::with_secrets(
            Paths::under(home.path()),
            settings,
            None,
            Arc::clone(&secrets),
        );
        let params = |client_id: &str, secret: Option<&str>| McpSaveParams {
            name: "gh".into(),
            config: McpServerConfig {
                command: None,
                args: Vec::new(),
                env: BTreeMap::new(),
                secret_env: BTreeMap::new(),
                url: Some("https://example.invalid/mcp".into()),
                headers: BTreeMap::new(),
                bearer_secret: None,
                allow: Vec::new(),
                enabled: true,
                timeout_s: None,
                limits: None,
                catalog: None,
                oauth: Some(McpOAuthConfig {
                    client_id: client_id.into(),
                    client_secret_set: false,
                    callback_port: Some(8123),
                    client_secret: secret.map(str::to_string),
                }),
            },
            secrets: BTreeMap::new(),
            create: false,
        };
        let name: SecretName = "mcp.gh.oauth-client-secret".parse().unwrap();
        let row = save(&state, params("app", Some("hunter2"))).unwrap().server;
        let oauth = row.config.oauth.clone().unwrap();
        assert!(oauth.client_secret_set && oauth.client_secret.is_none());
        assert_eq!(secrets.load(&name).unwrap().as_deref(), Some("hunter2"));
        let file = std::fs::read_to_string(state.paths().user_config_file()).unwrap();
        assert!(!file.contains("hunter2"), "{file}");
        assert!(
            !serde_json::to_string(&list(&state))
                .unwrap()
                .contains("hunter2")
        );

        // Saving again without a secret keeps it; a missing one is named.
        let row = save(&state, params("app", None)).unwrap().server;
        assert!(row.config.oauth.unwrap().client_secret_set);
        secrets.delete(&name).unwrap();
        let row = info(&state, "gh", &current(&state).unwrap().mcp.servers["gh"]);
        assert_eq!(row.status.missing_secrets, [name.to_string()]);

        // Another client id drops the old secret and the stored sign-in.
        save(&state, params("app", Some("hunter2"))).unwrap();
        let store = crate::mcp::KeychainCredentials(Arc::clone(&secrets));
        store.store("mcp.gh.oauth.access", "token").unwrap();
        let row = save(&state, params("other", None)).unwrap().server;
        assert!(!row.config.oauth.unwrap().client_secret_set);
        assert_eq!(secrets.load(&name).unwrap(), None);
        assert_eq!(store.load("mcp.gh.oauth.access").unwrap(), None);

        // Removing the server with its secrets deletes the client secret.
        save(&state, params("other", Some("hunter3"))).unwrap();
        let gone = McpRemoveParams {
            name: "gh".into(),
            forget_secrets: true,
        };
        remove(&state, gone).unwrap();
        assert_eq!(secrets.load(&name).unwrap(), None);
    }

    #[test]
    fn a_client_secret_of_another_owner_is_not_this_servers() {
        let mut server = McpServerSettings {
            url: Some("https://example.invalid/mcp".into()),
            ..McpServerSettings::default()
        };
        let theirs = secret_ref("mcp.slack.client-secret").unwrap();
        server.set_oauth("app", Some(theirs), None);
        assert!(own_references("gh", &server, None).is_err());
        let ours = secret_ref("mcp.gh.client-secret").unwrap();
        server.set_oauth("app", Some(ours), None);
        assert!(own_references("gh", &server, None).is_ok());
    }

    /// An MCP server that wants a sign-in and its authorization server, on one loopback port.
    async fn fake_sign_in_server() -> String {
        use axum::Json;
        use axum::http::{StatusCode, header};
        use axum::routing::{get, post};
        use serde_json::json;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let resource = json!({
            "resource": format!("{base}/mcp"),
            "authorization_servers": [base],
        });
        let metadata = json!({
            "issuer": base,
            "authorization_endpoint": format!("{base}/authorize"),
            "token_endpoint": format!("{base}/token"),
            "code_challenge_methods_supported": ["S256"],
        });
        let token = json!({
            "access_token": "at", "token_type": "Bearer", "expires_in": 3600,
            "refresh_token": "rt", "scope": "files:read",
        });
        let router = axum::Router::new()
            .route(
                "/mcp",
                post(|| async {
                    (
                        StatusCode::UNAUTHORIZED,
                        [(header::WWW_AUTHENTICATE, "Bearer")],
                    )
                }),
            )
            .route(
                "/.well-known/oauth-protected-resource/mcp",
                get(Json(resource)),
            )
            .route(
                "/.well-known/oauth-authorization-server",
                get(Json(metadata)),
            )
            .route("/token", post(Json(token)));
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        format!("{base}/mcp")
    }

    /// The query of a sign-in URL, by name.
    fn query(address: &str) -> HashMap<String, String> {
        reqwest::Url::parse(address)
            .unwrap()
            .query_pairs()
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect()
    }

    /// What the user's browser does with a sign-in URL, then waits for the sign-in to end.
    async fn finish_sign_in(state: &DaemonState, name: &str, address: &str) {
        let asked = query(address);
        let task = state
            .connector_status()
            .sign_ins()
            .remove(name)
            .unwrap()
            .task;
        let back = format!("{}?code=c&state={}", asked["redirect_uri"], asked["state"]);
        reqwest::get(back).await.unwrap();
        task.await.unwrap();
    }

    #[tokio::test]
    async fn a_missing_scope_is_listed_asked_for_at_login_and_cleared_by_it() {
        use imperium_config::{Config, Layer, MemorySecrets};
        use imperium_mcp::TokenSource;
        use imperium_protocol::methods::McpLoginParams;

        let url = fake_sign_in_server().await;
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        let file = paths.user_config_file();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            &file,
            format!(
                "[mcp.servers.docs]\nurl = \"{url}\"\n\
                 [mcp.servers.docs.oauth]\nclient_id = \"my-app\"\n"
            ),
        )
        .unwrap();
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let state =
            DaemonState::with_secrets(paths, settings, None, Arc::new(MemorySecrets::new()));
        let row = |state: &DaemonState| {
            list(state)
                .servers
                .into_iter()
                .find(|server| server.name == "docs")
                .unwrap()
                .status
        };
        let params = || McpLoginParams {
            name: "docs".into(),
        };

        let first = login(Arc::clone(&state), params()).await.unwrap();
        finish_sign_in(&state, "docs", &first.authorization_url).await;
        assert_eq!(row(&state).sign_in.as_deref(), Some("signed_in"));
        assert_eq!(row(&state).needs_scope, None);

        // A session's call was refused for lacking a scope: it is noted on the shared source.
        state
            .connector_status()
            .oauth_source("docs", state.secrets())
            .insufficient_scope(&url, "files:write");
        assert_eq!(row(&state).needs_scope.as_deref(), Some("files:write"));

        let again = login(Arc::clone(&state), params()).await.unwrap();
        assert_eq!(
            query(&again.authorization_url)
                .get("scope")
                .map(String::as_str),
            Some("files:read files:write")
        );
        finish_sign_in(&state, "docs", &again.authorization_url).await;
        assert_eq!(row(&state).sign_in.as_deref(), Some("signed_in"));
        assert_eq!(row(&state).needs_scope, None);
    }
}
