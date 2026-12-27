//! The known values: every secret the daemon can reach, gathered for one call and dropped with
//! it. A session's tools can print any of them, whether or not the session was given it, so the
//! set does not depend on what the session used.
//!
//! An OS keychain cannot list its entries, so each source is named here: what the configuration
//! names, the daemon's own fixed names, MCP sign-ins, plugin variables and the remote daemons this
//! computer connects to. A store that can list
//! itself adds every entry it holds. A source that cannot be read fails the call: its value could
//! be in the text, and nothing would say so.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use imperium_config::{
    CLOUD_KEY_SECRET, CloudSecret, CloudSecrets, GITHUB_TOKEN_SECRET, REMOTE_TOKEN_SECRET,
    SecretName, Settings,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::RedactionError;
use crate::signing::SIGNING_KEY_SECRET;
use crate::state::DaemonState;

/// The shortest value searched for: a shorter one would match ordinary text.
const SHORTEST: usize = 8;

/// The secret the `pool` module keeps this computer's key under.
const POOL_KEY_SECRET: &str = "imperium.remote.noise";
/// The secret the `pool` module keeps the digest of its worker mode file under.
const POOL_WORKER_SECRET: &str = "imperium.pool.worker";
/// The secret the `pool` module keeps the key it signs with under.
const POOL_SIGN_SECRET: &str = "imperium.pool.sign";
/// The key `imperium_config::repository_trust` seals its records with.
const REPOSITORY_TRUST_SECRET: &str = "imperium.repository-trust-key";
/// The secrets the `remote` module signs its state and speaks to the relay with.
const REMOTE_STATE_SECRET: &str = "imperium.remote.state";
const REMOTE_RELAY_SECRET: &str = "imperium.remote.relay";

/// Every secret with a fixed name that the daemon itself uses. A test collects the workspace's
/// `*_SECRET` constants and fails when one is missing here.
pub(super) const FIXED_NAMES: [&str; 12] = [
    CLOUD_KEY_SECRET,
    GITHUB_TOKEN_SECRET,
    REMOTE_TOKEN_SECRET,
    crate::openai::TOKEN_SECRET,
    imperium_local::hf::TOKEN_SECRET,
    // The machine pool's Noise key and worker mode digest: made only by a build with the `pool`
    // feature, searched for in every build.
    POOL_KEY_SECRET,
    REMOTE_STATE_SECRET,
    REMOTE_RELAY_SECRET,
    POOL_WORKER_SECRET,
    // This install's bundle signing key.
    SIGNING_KEY_SECRET,
    // The pool's result signing key and the key that seals repository trust records.
    POOL_SIGN_SECRET,
    REPOSITORY_TRUST_SECRET,
];

/// Tokens the daemon may have been given in its own environment instead of its store.
const ENVIRONMENT_TOKENS: [&str; 3] = ["GH_TOKEN", "GITHUB_TOKEN", "HF_TOKEN"];

/// Imperium Cloud's secrets, which only [`CloudSecrets`] may load.
const CLOUD_SECRETS: [CloudSecret; 3] = [
    CloudSecret::Key,
    CloudSecret::LimitsKey,
    CloudSecret::PendingRevocation,
];

/// The secret values of one call. It has no `Debug`, so it cannot be logged whole.
#[derive(Default)]
pub(super) struct Known {
    /// Each value as written.
    values: BTreeSet<String>,
    /// Each value as written, inside JSON and in base64. URL-encoded text is decoded instead.
    forms: BTreeSet<String>,
    /// The hashes of the paired phones' tokens, which are stored no other way.
    phones: BTreeSet<String>,
    /// The names of the secrets too short to search for.
    too_short: BTreeSet<String>,
}

impl Known {
    /// Test switch: the known values alone.
    #[cfg(all(test, feature = "pool"))]
    pub(super) fn of(values: &[&str]) -> Known {
        let mut known = Known::default();
        for value in values {
            known.add("test", value);
        }
        known
    }

    /// Every secret `state` can reach. `mentioned` are the MCP servers named in the session's own
    /// events: one removed from the configuration since keeps its sign-in in the keychain.
    pub(super) fn collect(
        state: &DaemonState,
        session: &str,
        mentioned: &BTreeSet<String>,
    ) -> Result<Known, RedactionError> {
        let mut known = Known::default();
        for name in ENVIRONMENT_TOKENS {
            if let Ok(value) = std::env::var(name) {
                known.add(name, &value);
            }
        }
        let remotes = remote_records(state)?;
        known.add_endpoint(state.paths().daemon_endpoint_file())?;
        for record in &remotes {
            known.add_endpoint(record.clone())?;
        }
        known.add_phones(state)?;
        let cloud = CloudSecrets::new(Arc::clone(state.secrets()));
        for secret in CLOUD_SECRETS {
            let name = secret.name().to_string();
            match cloud.load(secret) {
                Ok(value) => known.add_stored(&name, value.as_deref()),
                Err(_) => return Err(RedactionError::Unreadable(name)),
            }
        }
        for (name, secret) in names(state, session, mentioned, &remotes)? {
            // The store's error is left out: it is about the store, but it is not ours to vouch for.
            match state.secrets().load(&secret) {
                Ok(value) => {
                    // A session might hold the signing key's bytes in another spelling.
                    if name == SIGNING_KEY_SECRET {
                        let hex = value.as_deref().and_then(crate::signing::seed_hex);
                        known.add_stored(&name, hex.as_deref());
                    }
                    known.add_stored(&name, value.as_deref());
                }
                Err(_) => return Err(RedactionError::Unreadable(name)),
            }
        }
        // The session's Ratio key is in the data folder, sealed under one of the secrets above.
        if !session.is_empty() {
            match state.ratio_state().session_key_text(session) {
                Ok(key) => known.add_stored("the session's Ratio key", key.as_deref()),
                Err(_) => {
                    return Err(RedactionError::Unreadable("the session's Ratio key".into()));
                }
            }
        }
        Ok(known)
    }

    /// Every spelling of a known value to look for in text, besides the URL-encoded ones.
    pub(super) fn forms(&self) -> impl Iterator<Item = &str> {
        self.forms.iter().map(String::as_str)
    }

    /// Whether `text` holds a known value as written, or a paired phone's token.
    pub(super) fn is_in(&self, text: &str) -> bool {
        self.values
            .iter()
            .any(|value| text.contains(value.as_str()))
            || super::find::hex_tokens(text).any(|span| self.is_phone_token(&text[span]))
    }

    /// Whether `candidate`, 64 hexadecimal characters, is a paired phone's token.
    pub(super) fn is_phone_token(&self, candidate: &str) -> bool {
        // Tokens are made in lower case; a tool may print one in capitals.
        !self.phones.is_empty()
            && self
                .phones
                .contains(&sha256(&candidate.to_ascii_lowercase()))
    }

    pub(super) fn too_short(&self) -> Vec<String> {
        self.too_short.iter().cloned().collect()
    }

    /// Adds what a store holds under `name`. A JSON record is not matched whole: its secret
    /// fields are, and the rest (an issuer, a client id) is left readable.
    fn add_stored(&mut self, name: &str, stored: Option<&str>) {
        let Some(stored) = stored else { return };
        let record = serde_json::from_str::<Value>(stored)
            .ok()
            .filter(|value| value.is_object() || value.is_array());
        let Some(record) = record else {
            self.add(name, stored);
            return;
        };
        let mut fields = Vec::new();
        // A list's own items are values of the secret, such as keys waiting to be revoked.
        secret_fields(&record, record.is_array(), &mut fields);
        if fields.is_empty() && !oauth_record(name) {
            // A record of some other shape: which part is secret is not known, so all of it is.
            self.add(name, stored);
        }
        for field in fields {
            self.add(name, field);
        }
    }

    fn add(&mut self, name: &str, value: &str) {
        let value = value.trim();
        if value.is_empty() {
            return;
        }
        if value.chars().count() < SHORTEST {
            self.too_short.insert(name.to_string());
            return;
        }
        self.forms.extend(spellings(value));
        self.values.insert(value.to_string());
    }

    /// The connection token in an endpoint file: this daemon's, or a remote one's record.
    fn add_endpoint(&mut self, file: PathBuf) -> Result<(), RedactionError> {
        let name = file_name(&file);
        if let Some(endpoint) = read_json(file)? {
            let mut fields = Vec::new();
            secret_fields(&endpoint, false, &mut fields);
            for field in fields {
                self.add(&name, field);
            }
        }
        Ok(())
    }

    fn add_phones(&mut self, state: &DaemonState) -> Result<(), RedactionError> {
        let devices = read_json(state.data_dir().join("devices.json"))?;
        for device in devices.iter().filter_map(Value::as_array).flatten() {
            if let Some(hash) = device["token_sha256"].as_str() {
                self.phones.insert(hash.to_ascii_lowercase());
            }
        }
        Ok(())
    }
}

fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// The records of the remote daemons `imperium remote` connects to (`<data>/remotes/*.json`).
fn remote_records(state: &DaemonState) -> Result<Vec<PathBuf>, RedactionError> {
    let unreadable = |_| RedactionError::Unreadable("the folder of recorded remotes".into());
    let entries = match std::fs::read_dir(state.data_dir().join("remotes")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(unreadable(error)),
    };
    let mut records = Vec::new();
    for entry in entries {
        let path = entry.map_err(unreadable)?.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            records.push(path);
        }
    }
    Ok(records)
}

/// The token names of the servers saved in the desktop app (`<config>/desktop/servers`).
fn desktop_server_names(config: &Path) -> Result<Vec<String>, RedactionError> {
    let unreadable = || RedactionError::Unreadable("the desktop app's saved servers".into());
    let entries = match std::fs::read_dir(config.join("desktop").join("servers")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(unreadable()),
    };
    let mut names = Vec::new();
    for entry in entries {
        let path = entry.map_err(|_| unreadable())?.path();
        let file = file_name(&path);
        if !(file.starts_with("server-") && file.ends_with(".json")) {
            continue;
        }
        let Some(profile) = read_json(path)? else {
            continue;
        };
        let target = &profile["target"];
        // An SSH profile stores no token here.
        if target["kind"] != "tls" {
            continue;
        }
        let name = target["pin"]
            .as_str()
            .and_then(|pin| pin.parse::<imperium_client::SpkiPin>().ok())
            .zip(profile["name"].as_str().zip(target["url"].as_str()))
            .and_then(|(pin, (name, url))| {
                imperium_config::desktop_server_secret(name, url, &pin.to_string())
            })
            .ok_or_else(unreadable)?;
        names.push(name.to_string());
    }
    Ok(names)
}

/// A JSON file of the daemon's; `None` when there is none.
fn read_json(path: PathBuf) -> Result<Option<Value>, RedactionError> {
    let unreadable = || RedactionError::Unreadable(file_name(&path));
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| unreadable()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(unreadable()),
    }
}

/// The names of the secrets to load, except Imperium Cloud's.
fn names(
    state: &DaemonState,
    session: &str,
    mentioned: &BTreeSet<String>,
    remotes: &[PathBuf],
) -> Result<BTreeMap<String, SecretName>, RedactionError> {
    let mut names: BTreeSet<String> = FIXED_NAMES.map(str::to_string).into();
    // A remote reached over TLS keeps its token here and not in its record, which alone names it
    // (`token_secret` in the CLI's `remote/tls.rs`).
    names.extend(
        remotes
            .iter()
            .filter_map(|record| record.file_stem()?.to_str())
            .map(|remote| format!("remote.{remote}.token")),
    );
    names.extend(desktop_server_names(&state.config_dir())?);
    let mut servers = mentioned.clone();
    let mut plugin_dirs = vec![state.config_dir().join("plugins")];

    let environments = state.environments().list();
    let merged = environments
        .iter()
        .map(|environment| state.environment_settings(Some(&environment.id)).settings);
    for settings in std::iter::once(Settings::clone(&state.settings())).chain(merged) {
        let document = serde_json::to_value(&settings)
            .map_err(|_| RedactionError::Unreadable("the configuration".into()))?;
        referenced(&document, &mut names);
        servers.extend(settings.mcp.servers.into_keys());
        plugin_dirs.extend(settings.extensions.plugin_dirs);
    }
    for folder in environments
        .iter()
        .flat_map(|environment| &environment.folders)
    {
        servers.extend(project_servers(&PathBuf::from(folder).join(".mcp.json")));
    }
    for folder in imperium_extensions::plugins::plugin_folders(&plugin_dirs) {
        let Some(plugin) = crate::plugin_records::parse(&folder) else {
            continue;
        };
        servers.extend(plugin.servers.iter().map(|server| server.name.clone()));
        names.extend(
            plugin
                .required_secrets
                .iter()
                .filter_map(|variable| {
                    crate::plugin_install::secret_name(&plugin.name, variable).ok()
                })
                .map(|name| name.to_string()),
        );
    }
    for server in servers {
        names.extend(imperium_mcp::oauth::all_credential_keys(&server));
    }

    // A name that does not parse cannot be in a store, and one of Imperium's own that a
    // configuration names is refused there and gathered below.
    let mut found: BTreeMap<String, SecretName> = names
        .into_iter()
        .filter_map(|name| Some((name.clone(), name.parse().ok()?)))
        .collect();
    let listed = state
        .secrets()
        .stored_names()
        .map_err(|_| RedactionError::Unreadable("the list of stored secrets".into()))?;
    // Names of Imperium's own, which do not parse: every fixed one (the cloud's is removed
    // below), and the push key of each paired device.
    let internal = FIXED_NAMES
        .into_iter()
        .filter(|name| imperium_config::reserved_secret(name))
        .map(SecretName::internal)
        .chain(state.devices().list().into_iter().filter_map(|device| {
            SecretName::internal_owned(format!("imperium.remote.push.{}", device.id))
        }));
    for name in crate::ratio_state::key_names(session)
        .chain(internal)
        .chain(listed.into_iter().flatten())
    {
        found.insert(name.to_string(), name);
    }
    for secret in CLOUD_SECRETS {
        found.remove(secret.name().as_str());
    }
    Ok(found)
}

/// The servers a project's `.mcp.json` names, whether or not the project is trusted now.
fn project_servers(file: &Path) -> Vec<String> {
    let document: Option<Value> = std::fs::read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    document
        .as_ref()
        .and_then(|document| document["mcpServers"].as_object())
        .map(|servers| servers.keys().cloned().collect())
        .unwrap_or_default()
}

/// The secrets a configuration names, wherever it names one: a reference (`{ secret = "name" }`),
/// a setting whose key ends in `_secret`, and `${secret:name}` inside a text. Walking the whole
/// document rather than listing the fields means a new setting is covered when it is added.
fn referenced(document: &Value, names: &mut BTreeSet<String>) {
    match document {
        Value::Object(fields) => {
            for (key, value) in fields {
                match value {
                    Value::String(name) if key == "secret" || key.ends_with("_secret") => {
                        names.insert(name.clone());
                    }
                    other => referenced(other, names),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| referenced(item, names)),
        Value::String(text) => names.extend(
            text.split("${secret:")
                .skip(1)
                .filter_map(|rest| rest.split_once('}'))
                .map(|(name, _)| name.to_string()),
        ),
        _ => {}
    }
}

/// Whether `name` is an MCP sign-in's JSON record, whose secret fields are optional.
fn oauth_record(name: &str) -> bool {
    name.starts_with("mcp.") && (name.ends_with(".oauth.meta") || name.ends_with(".oauth.client"))
}

/// The strings in `value` that sit in a field named for a secret (`within`: `value` does).
fn secret_fields<'a>(value: &'a Value, within: bool, found: &mut Vec<&'a str>) {
    const FIELDS: [&str; 11] = [
        "client_secret",
        "access",
        "access_token",
        "refresh",
        "refresh_token",
        "id_token",
        "token",
        "secret",
        "password",
        "api_key",
        "private_key",
    ];
    match value {
        Value::String(text) if within => found.push(text),
        Value::Array(items) => items
            .iter()
            .for_each(|item| secret_fields(item, within, found)),
        Value::Object(fields) => {
            for (key, value) in fields {
                let named = FIELDS.iter().any(|field| key.eq_ignore_ascii_case(field));
                secret_fields(value, within || named, found);
            }
        }
        _ => {}
    }
}

/// `value` as a tool may print it: as written, inside JSON, and in base64 and base64url with and
/// without padding.
fn spellings(value: &str) -> BTreeSet<String> {
    let escaped = Value::String(value.to_string()).to_string();
    BTreeSet::from([
        value.to_string(),
        escaped[1..escaped.len() - 1].to_string(),
        STANDARD.encode(value),
        URL_SAFE.encode(value),
        STANDARD_NO_PAD.encode(value),
        URL_SAFE_NO_PAD.encode(value),
    ])
}

/// The lowercase hexadecimal SHA-256 of `text`, as a paired phone's token is stored.
fn sha256(text: &str) -> String {
    imperium_api::encoding::hex(&Sha256::digest(text.as_bytes()))
}
