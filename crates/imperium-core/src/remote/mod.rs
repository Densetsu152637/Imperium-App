//! Remote access through the relay: whether it is on and what the daemon signs for it.
//!
//! It is off unless the user turned it on with `remote.enable`. The only record of that is
//! `<data>/remote/state.json`, which carries a MAC under the secret `imperium.remote.state`: a
//! missing, unreadable or badly signed file means off, and no setting or environment variable
//! turns it on. The names `imperium.remote.*` are reserved, so no RPC reads or writes them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use imperium_api::encoding::hex;
pub(crate) use imperium_api::time::unix_secs as now;
use imperium_config::{SecretName, SecretStore};
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::RemoteStatusResult;
use imperium_remote_proto::control::Revoke;
use imperium_remote_proto::keys::{Addr, RelayPublicKey, RelaySigningKey};
use imperium_remote_proto::random_bytes;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;

use crate::DaemonState;

pub(crate) mod link;
pub(crate) mod push;

/// The key that signs `state.json`.
const STATE_SECRET: &str = "imperium.remote.state";
/// The daemon's Ed25519 relay key, as a hex seed.
const RELAY_SECRET: &str = "imperium.remote.relay";
const FOLDER: &str = "remote";
/// How long a revocation is sent again after every registration: no bound ticket outlives it.
const REVOKE_KEPT_SECS: u64 = imperium_remote_proto::limits::BOUND_TICKET_LIFETIME_SECS;

/// What the daemon holds for remote access.
#[derive(Debug, Default)]
pub struct Remote {
    /// Wakes the link when the state changed.
    changed: Arc<Notify>,
    /// Makes `enable` and `disable` follow one another.
    writing: Mutex<()>,
    /// A test's relay: its host and the address to connect to.
    #[cfg(feature = "test-hooks")]
    test_relay: Mutex<Option<(String, String)>>,
}

impl Remote {
    /// Points the daemon at a relay on loopback.
    #[cfg(feature = "test-hooks")]
    pub fn set_relay_for_tests(&self, host: &str, url: &str) {
        *self
            .test_relay
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some((host.to_string(), url.to_string()));
        self.changed.notify_waiters();
    }

    /// The relay's host and the URL the daemon registers at.
    pub(crate) fn relay(&self) -> (String, String) {
        #[cfg(feature = "test-hooks")]
        if let Some(relay) = self
            .test_relay
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            return relay;
        }
        let host = imperium_config::DEFAULT_RELAY_HOST;
        (host.to_string(), format!("wss://{host}/v1/daemon"))
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct StateFile {
    on: bool,
    relay: String,
    mac: String,
    /// The counter of the last sealed push title.
    #[serde(default)]
    push_counter: u64,
    /// Phones' push handles, by device id.
    #[serde(default)]
    push: BTreeMap<String, PushTarget>,
    /// The user's switch for pooling through the relay (`pool.relay.set`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pool_relay: bool,
}

/// Where one phone's pushes go.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PushTarget {
    handle: String,
    /// Whether the phone asked for titles.
    titles: bool,
}

fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join(FOLDER)
}

pub(crate) fn unhex32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 32];
    for (at, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(at * 2..at * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// HMAC-SHA256.
fn mac(key: &[u8; 32], message: &[u8]) -> String {
    let pad = |with: u8| {
        let mut block = [with; 64];
        for (at, byte) in key.iter().enumerate() {
            block[at] ^= byte;
        }
        block
    };
    let inner = Sha256::new()
        .chain_update(pad(0x36))
        .chain_update(message)
        .finalize();
    hex(&Sha256::new()
        .chain_update(pad(0x5c))
        .chain_update(inner)
        .finalize())
}

fn signed_text(file: &StateFile) -> Vec<u8> {
    let mut text = format!("imperium.remote.state\n{}\n{}", file.on, file.relay);
    // Left out while unused, so a file from before pushes still verifies.
    if file.push_counter > 0 || !file.push.is_empty() {
        text.push_str(&format!("\n{}", file.push_counter));
        for (device, target) in &file.push {
            text.push_str(&format!("\n{device} {} {}", target.handle, target.titles));
        }
    }
    // The last line, only while on, so an older file still verifies. A device line ends in
    // `true` or `false` after two spaces and a counter line is digits, so neither reads as it.
    if file.pool_relay {
        text.push_str("\npool_relay");
    }
    text.into_bytes()
}

/// A 32-byte secret, made and stored on first use when `create`. One that is stored but is not
/// a key is an error, never replaced.
fn secret(
    secrets: &dyn SecretStore,
    name: &'static str,
    create: bool,
) -> Result<Option<[u8; 32]>, String> {
    secret_named(secrets, &SecretName::internal(name), create)
}

fn secret_named(
    secrets: &dyn SecretStore,
    secret_name: &SecretName,
    create: bool,
) -> Result<Option<[u8; 32]>, String> {
    match secrets
        .load(secret_name)
        .map_err(|error| error.to_string())?
    {
        Some(stored) => unhex32(&stored)
            .map(Some)
            .ok_or_else(|| "a remote access secret does not hold a key".to_string()),
        None if create => {
            let key: [u8; 32] = random_bytes();
            secrets
                .store(secret_name, &hex(&key))
                .map_err(|error| error.to_string())?;
            Ok(Some(key))
        }
        None => Ok(None),
    }
}

pub(crate) fn relay_key(
    secrets: &dyn SecretStore,
    create: bool,
) -> Result<Option<RelaySigningKey>, String> {
    Ok(secret(secrets, RELAY_SECRET, create)?.map(|seed| RelaySigningKey::from_seed(&seed)))
}

/// `state.json` under `data_dir`, only when this computer signed it.
fn read_state(data_dir: &Path, secrets: &dyn SecretStore) -> Option<StateFile> {
    let text = std::fs::read_to_string(folder(data_dir).join("state.json")).ok()?;
    let file = serde_json::from_str::<StateFile>(&text).ok()?;
    let key = secret(secrets, STATE_SECRET, false).ok()??;
    let expected = mac(&key, &signed_text(&file));
    constant_time_eq::constant_time_eq(expected.as_bytes(), file.mac.as_bytes()).then_some(file)
}

/// Whether `state.json` under `data_dir` says on, for the relay at `host`.
fn read_on(data_dir: &Path, secrets: &dyn SecretStore, host: &str) -> bool {
    read_state(data_dir, secrets).is_some_and(|file| file.on && file.relay == host)
}

pub(crate) fn write_state(
    data_dir: &Path,
    secrets: &dyn SecretStore,
    on: bool,
    host: &str,
) -> Result<(), String> {
    let mut file = kept_state(data_dir, secrets, host);
    file.on = on;
    save_state(data_dir, secrets, file)
}

/// What the signed file holds for the relay at `host`, or an empty one that is off: push
/// handles, the counter and the pool's switch outlive turning remote access off and on.
fn kept_state(data_dir: &Path, secrets: &dyn SecretStore, host: &str) -> StateFile {
    read_state(data_dir, secrets)
        .filter(|file| file.relay == host)
        .unwrap_or_else(|| StateFile {
            on: false,
            relay: host.to_string(),
            mac: String::new(),
            push_counter: 0,
            push: BTreeMap::new(),
            pool_relay: false,
        })
}

/// Writes the pool's relay switch. The caller holds the writing lock.
#[cfg(any(test, feature = "pool-relay"))]
fn write_pool_relay(
    data_dir: &Path,
    secrets: &dyn SecretStore,
    on: bool,
    host: &str,
) -> Result<(), String> {
    let mut file = kept_state(data_dir, secrets, host);
    file.pool_relay = on;
    save_state(data_dir, secrets, file)
}

/// Whether the user turned pooling through the relay on. Only the signed file says so.
#[cfg(feature = "pool-relay")]
pub(crate) fn pool_relay_on(state: &DaemonState) -> bool {
    !state.settings().daemon.server
        && read_state(state.data_dir(), state.secrets().as_ref())
            .is_some_and(|file| file.pool_relay && file.relay == state.remote().relay().0)
}

/// Writes the pool's relay switch and hands it to `apply`, both under the writing lock, so the
/// file and the running pool cannot disagree. Turning it on needs what remote access needs: a
/// relay host and an account. Turning it off applies even when the file cannot be written.
#[cfg(feature = "pool-relay")]
pub(crate) fn set_pool_relay<T>(
    state: &DaemonState,
    on: bool,
    apply: impl FnOnce(bool) -> T,
) -> Result<T, ErrorObject> {
    let host = if on {
        usable_relay(state)?
    } else {
        state.remote().relay().0
    };
    let remote = state.remote();
    let _writing = remote
        .writing
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let secrets = state.secrets().as_ref();
    let written = write_pool_relay(state.data_dir(), secrets, on, &host);
    if on {
        written.map_err(internal)?;
        Ok(apply(true))
    } else {
        let applied = apply(false);
        written.map_err(internal)?;
        Ok(applied)
    }
}

/// Signs and replaces `state.json`. The caller holds the writing lock.
fn save_state(
    data_dir: &Path,
    secrets: &dyn SecretStore,
    mut file: StateFile,
) -> Result<(), String> {
    let key = secret(secrets, STATE_SECRET, true)?.ok_or("no state key")?;
    file.mac = mac(&key, &signed_text(&file));
    let dir = folder(data_dir);
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let text = serde_json::to_string(&file).map_err(|error| error.to_string())?;
    let partial = dir.join("state.json.tmp");
    std::fs::write(&partial, text).map_err(|error| error.to_string())?;
    std::fs::rename(&partial, dir.join("state.json")).map_err(|error| error.to_string())
}

/// Whether remote access is on.
pub(crate) fn enabled(state: &DaemonState) -> bool {
    !state.settings().daemon.server
        && read_on(
            state.data_dir(),
            state.secrets().as_ref(),
            &state.remote().relay().0,
        )
}

/// What `remote.status` answers.
pub(crate) fn status(state: &DaemonState) -> RemoteStatusResult {
    let on = enabled(state);
    let key = relay_key(state.secrets().as_ref(), false).ok().flatten();
    RemoteStatusResult {
        on,
        // Present exactly when this build names a relay, on or off: the app says Imperium Cloud
        // is not open without one.
        relay: Some(state.remote().relay().0).filter(|host| !host.ends_with(".invalid")),
        account_email: crate::cloud::status(state)
            .account
            .map(|account| account.email),
        fingerprint: key.map(|key| hex(&Addr::of_daemon(&key.public()).0)),
    }
}

fn internal(message: String) -> ErrorObject {
    ErrorObject::new(codes::INTERNAL_ERROR, message)
}

/// The relay's host, when this daemon can use it: the build names one and an account is signed
/// in.
fn usable_relay(state: &DaemonState) -> Result<String, ErrorObject> {
    let (host, _) = state.remote().relay();
    if host.ends_with(".invalid") {
        return Err(internal(
            "Imperium Cloud is not open yet: this build names no relay host, so remote access \
             stays off"
                .to_string(),
        ));
    }
    if crate::cloud::device_key(state).is_none() {
        return Err(internal(
            "remote access needs Imperium Cloud: sign in under Settings, Imperium Cloud, or run \
             `imperium cloud login`"
                .to_string(),
        ));
    }
    Ok(host)
}

/// `remote.enable`, whose caller the gate already admitted.
pub(crate) fn enable(state: &DaemonState) -> Result<RemoteStatusResult, ErrorObject> {
    let host = usable_relay(state)?;
    {
        let remote = state.remote();
        let _writing = remote
            .writing
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let secrets = state.secrets().as_ref();
        relay_key(secrets, true).map_err(internal)?;
        write_state(state.data_dir(), secrets, true, &host).map_err(internal)?;
    }
    state.remote().changed.notify_waiters();
    Ok(status(state))
}

/// `remote.disable`: the link closes.
pub(crate) fn disable(state: &DaemonState) -> Result<RemoteStatusResult, ErrorObject> {
    {
        let remote = state.remote();
        let _writing = remote
            .writing
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (host, _) = remote.relay();
        write_state(state.data_dir(), state.secrets().as_ref(), false, &host).map_err(internal)?;
    }
    state.remote().changed.notify_waiters();
    Ok(status(state))
}

/// A revoked phone, to be told to the relay.
#[derive(Debug, Serialize, Deserialize)]
struct Revoked {
    relay_key: String,
    at: u64,
}

fn revoked(data_dir: &Path) -> Vec<Revoked> {
    std::fs::read_to_string(folder(data_dir).join("revoked.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Keeps a forgotten phone's relay key until the relay has no ticket of it left to honour.
pub(crate) fn queue_revoke(data_dir: &Path, relay_key: &str) {
    let mut list = revoked(data_dir);
    let at = now();
    list.retain(|old| old.relay_key != relay_key && at.saturating_sub(old.at) < REVOKE_KEPT_SECS);
    list.push(Revoked {
        relay_key: relay_key.to_string(),
        at,
    });
    let dir = folder(data_dir);
    let written = std::fs::create_dir_all(&dir).and_then(|()| {
        let text = serde_json::to_string(&list).map_err(std::io::Error::other)?;
        std::fs::write(dir.join("revoked.json"), text)
    });
    if let Err(error) = written {
        tracing::error!(%error, "a revocation could not be kept for the relay");
    }
}

/// The signed revocations to send the relay.
fn revocations(data_dir: &Path, key: &RelaySigningKey) -> Vec<Revoke> {
    revoked(data_dir)
        .into_iter()
        .filter_map(|entry| {
            let phone = RelayPublicKey::from_bytes(&unhex32(&entry.relay_key)?).ok()?;
            Some(Revoke::sign(key, phone, entry.at))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_config::MemorySecrets;

    #[test]
    fn only_a_signed_file_for_this_relay_is_on() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = MemorySecrets::default();
        assert!(!read_on(dir.path(), &secrets, "relay.test"), "no file");
        write_state(dir.path(), &secrets, true, "relay.test").unwrap();
        assert!(read_on(dir.path(), &secrets, "relay.test"));
        assert!(
            !read_on(dir.path(), &secrets, "other.test"),
            "another relay"
        );
        let file = folder(dir.path()).join("state.json");
        let text = std::fs::read_to_string(&file).unwrap();
        write_state(dir.path(), &secrets, false, "relay.test").unwrap();
        let off = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, off.replace("false", "true")).unwrap();
        assert!(!read_on(dir.path(), &secrets, "relay.test"), "edited");
        std::fs::write(&file, &text).unwrap();
        assert!(
            !read_on(dir.path(), &MemorySecrets::default(), "relay.test"),
            "another key"
        );
        std::fs::write(&file, "not json").unwrap();
        assert!(!read_on(dir.path(), &secrets, "relay.test"), "unreadable");
    }

    #[test]
    fn the_pool_relay_switch_is_signed_and_outlives_remote_access() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = MemorySecrets::default();
        let switch = || read_state(dir.path(), &secrets).map(|file| (file.on, file.pool_relay));
        write_pool_relay(dir.path(), &secrets, true, "relay.test").unwrap();
        assert_eq!(switch(), Some((false, true)), "remote access stays off");
        write_state(dir.path(), &secrets, true, "relay.test").unwrap();
        write_state(dir.path(), &secrets, false, "relay.test").unwrap();
        assert_eq!(switch(), Some((false, true)), "after remote.disable");

        // Neither the field added by hand nor taken away verifies.
        let file = folder(dir.path()).join("state.json");
        let signed = std::fs::read_to_string(&file).unwrap();
        let removed = signed.replace(",\"pool_relay\":true", "");
        assert_ne!(removed, signed);
        std::fs::write(&file, removed).unwrap();
        assert_eq!(switch(), None);
        std::fs::write(&file, &signed).unwrap();
        write_pool_relay(dir.path(), &secrets, false, "relay.test").unwrap();
        let off = std::fs::read_to_string(&file).unwrap();
        assert!(!off.contains("pool_relay"), "{off}");
        std::fs::write(&file, off.replacen('{', "{\"pool_relay\":true,", 1)).unwrap();
        assert_eq!(switch(), None);
    }

    #[test]
    fn a_state_file_from_before_the_pool_switch_still_verifies() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = MemorySecrets::default();
        let key = secret(&secrets, STATE_SECRET, true).unwrap().unwrap();
        let mac = mac(&key, b"imperium.remote.state\ntrue\nrelay.test");
        std::fs::create_dir_all(folder(dir.path())).unwrap();
        std::fs::write(
            folder(dir.path()).join("state.json"),
            format!("{{\"on\":true,\"relay\":\"relay.test\",\"mac\":\"{mac}\"}}"),
        )
        .unwrap();
        let file = read_state(dir.path(), &secrets).unwrap();
        assert!(file.on);
        assert!(!file.pool_relay);
    }

    #[test]
    fn the_push_counter_and_handles_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = MemorySecrets::default();
        write_state(dir.path(), &secrets, true, "relay.test").unwrap();
        let mut file = read_state(dir.path(), &secrets).unwrap();
        file.push_counter = 7;
        let target = PushTarget {
            handle: "0a".repeat(16),
            titles: false,
        };
        file.push.insert("phone".into(), target);
        save_state(dir.path(), &secrets, file).unwrap();
        write_state(dir.path(), &secrets, false, "relay.test").unwrap();
        write_state(dir.path(), &secrets, true, "relay.test").unwrap();
        let file = read_state(dir.path(), &secrets).unwrap();
        assert_eq!(file.push_counter, 7);
        assert!(!file.push["phone"].titles);
    }

    #[test]
    fn a_revocation_is_kept_once_and_signed() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = RelaySigningKey::generate();
        let phone = RelaySigningKey::generate().public();
        queue_revoke(dir.path(), &hex(&phone.to_bytes()));
        queue_revoke(dir.path(), &hex(&phone.to_bytes()));
        let all = revocations(dir.path(), &daemon);
        assert_eq!(all.len(), 1);
        assert!(all[0].verify(&daemon.public()));
    }
}
