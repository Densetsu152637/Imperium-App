//! Remote access through the relay: whether it is on and what the daemon signs for it.
//!
//! It is off unless the user turned it on with `remote.enable`. The only record of that is
//! `<data>/remote/state.json`, which carries a MAC under the secret `imperium.remote.state`: a
//! missing, unreadable or badly signed file means off, and no setting or environment variable
//! turns it on. The names `imperium.remote.*` are reserved, so no RPC reads or writes them.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use imperium_api::encoding::hex;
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

fn signed_text(on: bool, relay: &str) -> Vec<u8> {
    format!("imperium.remote.state\n{on}\n{relay}").into_bytes()
}

/// A 32-byte secret, made and stored on first use when `create`. One that is stored but is not
/// a key is an error, never replaced.
fn secret(
    secrets: &dyn SecretStore,
    name: &'static str,
    create: bool,
) -> Result<Option<[u8; 32]>, String> {
    let secret_name = SecretName::internal(name);
    match secrets
        .load(&secret_name)
        .map_err(|error| error.to_string())?
    {
        Some(stored) => unhex32(&stored)
            .map(Some)
            .ok_or_else(|| format!("{name} does not hold a key")),
        None if create => {
            let key: [u8; 32] = random_bytes();
            secrets
                .store(&secret_name, &hex(&key))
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

/// Whether `state.json` under `data_dir` says on, for the relay at `host`.
fn read_on(data_dir: &Path, secrets: &dyn SecretStore, host: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(folder(data_dir).join("state.json")) else {
        return false;
    };
    let Ok(file) = serde_json::from_str::<StateFile>(&text) else {
        return false;
    };
    let Ok(Some(key)) = secret(secrets, STATE_SECRET, false) else {
        return false;
    };
    let expected = mac(&key, &signed_text(file.on, &file.relay));
    constant_time_eq::constant_time_eq(expected.as_bytes(), file.mac.as_bytes())
        && file.on
        && file.relay == host
}

pub(crate) fn write_state(
    data_dir: &Path,
    secrets: &dyn SecretStore,
    on: bool,
    host: &str,
) -> Result<(), String> {
    let key = secret(secrets, STATE_SECRET, true)?.ok_or("no state key")?;
    let file = StateFile {
        on,
        relay: host.to_string(),
        mac: mac(&key, &signed_text(on, host)),
    };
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
        relay: on.then(|| state.remote().relay().0),
        account_email: crate::cloud::status(state)
            .account
            .map(|account| account.email),
        fingerprint: key.map(|key| hex(&Addr::of_daemon(&key.public()).0)),
    }
}

fn internal(message: String) -> ErrorObject {
    ErrorObject::new(codes::INTERNAL_ERROR, message)
}

/// `remote.enable`, whose caller the gate already admitted.
pub(crate) fn enable(state: &DaemonState) -> Result<RemoteStatusResult, ErrorObject> {
    let (host, _) = state.remote().relay();
    if host.ends_with(".invalid") {
        return Err(internal(
            "remote access has no relay yet: this build names no relay host, so it stays off"
                .to_string(),
        ));
    }
    if crate::cloud::device_key(state).is_none() {
        return Err(internal(
            "remote access needs Imperium Cloud: run `imperium cloud login` first".to_string(),
        ));
    }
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

pub(crate) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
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
