//! Worker mode: whether this computer listens for the paired ones that may send it work. Off
//! until the user turns it on.
//!
//! The choice is kept in `<data>/pool/worker.json`, not in the settings, and the file's SHA-256 is
//! kept in the secret store. A file whose digest is another one turns nothing on, so neither an
//! edit of it nor an older copy put back does (`config.toml` has no say at all).

use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use imperium_api::encoding::hex;
use imperium_config::{SecretName, SecretStore};
use imperium_protocol::methods::PoolWorkerMode;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::audit::Event;
use super::listener::{self, Listening};
use super::{Pool, PoolError, availability, lock, pairing};
use crate::DaemonState;

const FILE: &str = "worker.json";
/// The secret that holds the digest of [`FILE`].
const DIGEST_SECRET: &str = "imperium.pool.worker";

/// What the user chose, as [`FILE`] keeps it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct State {
    pub(super) enabled: bool,
    pub(super) paused: bool,
    pub(super) on_battery: bool,
    /// Where it listened last, so that the other computers find it there again.
    pub(super) listen: Option<SocketAddr>,
}

#[derive(Default)]
struct Inner {
    state: State,
    /// The listener, open exactly while worker mode is on.
    listening: Option<Listening>,
}

#[derive(Default)]
pub(super) struct Worker {
    inner: Mutex<Inner>,
    /// Held through a change, so that two do not mix.
    changing: tokio::sync::Mutex<()>,
}

impl Worker {
    /// Where the paired computers find the listener; empty while worker mode is off.
    pub(super) fn reachable(&self) -> Vec<SocketAddr> {
        self.address()
            .map(pairing::lan_addresses)
            .unwrap_or_default()
    }

    pub(super) fn is_on(&self) -> bool {
        self.address().is_some()
    }

    pub(super) fn state(&self) -> State {
        lock(&self.inner).state.clone()
    }

    fn address(&self) -> Option<SocketAddr> {
        let inner = lock(&self.inner);
        inner.listening.as_ref().map(|listening| listening.address)
    }
}

/// Opens the listener again when worker mode was on as the daemon stopped, and says where.
/// Nothing is read but whether [`FILE`] is there when worker mode was never used.
pub async fn resume(daemon: &Arc<DaemonState>) -> Result<Option<SocketAddr>, PoolError> {
    let file = file(daemon);
    if !file.exists() {
        return Ok(None);
    }
    let pool = super::of(daemon)?;
    let _changing = pool.worker.changing.lock().await;
    let secrets = Arc::clone(daemon.secrets());
    let Some(state) = off_thread(move || load(&file, secrets.as_ref())).await? else {
        tracing::warn!(
            "<data>/pool/worker.json is not the file Imperium saved, so worker mode stays off"
        );
        return Ok(None);
    };
    let (enabled, saved) = (state.enabled, state.listen);
    lock(&pool.worker.inner).state = state.clone();
    if !enabled {
        return Ok(None);
    }
    let listening = open_saved(daemon, &pool, saved).await?;
    let address = listening.address;
    if saved.is_some_and(|saved| saved != address) {
        let mut state = state;
        state.listen = Some(address);
        save(daemon, &state).await?;
        lock(&pool.worker.inner).state = state;
    }
    lock(&pool.worker.inner).listening = Some(listening);
    Ok(Some(address))
}

/// Listens where worker mode listened before. Where that no longer can be (another program holds
/// the port, or the address is gone), on a free port there, or else anywhere on the local
/// network: nobody named an address now, and worker mode must be able to come back.
async fn open_saved(
    daemon: &Arc<DaemonState>,
    pool: &Arc<Pool>,
    saved: Option<SocketAddr>,
) -> Result<listener::Listening, PoolError> {
    let Some(saved) = saved else {
        return listener::open(daemon, pool, ANYWHERE).await;
    };
    let mut why = match listener::open(daemon, pool, saved).await {
        Err(why @ PoolError::Listen { .. }) => why,
        opened => return opened,
    };
    for address in [SocketAddr::new(saved.ip(), 0), ANYWHERE] {
        match listener::open(daemon, pool, address).await {
            Ok(opened) => {
                tracing::warn!(
                    %why,
                    now = %opened.address,
                    "worker mode listens at a new address: paired computers must learn it"
                );
                return Ok(opened);
            }
            Err(error @ PoolError::Listen { .. }) => why = error,
            Err(error) => return Err(error),
        }
    }
    Err(why)
}

/// Every network interface and a free port.
const ANYWHERE: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);

/// Turns worker mode on or off. On, it listens on `listen`, or else where it did before.
/// Off holds for this daemon even when it could not be saved, which is the error.
pub async fn enable(
    daemon: &Arc<DaemonState>,
    enabled: bool,
    listen: Option<SocketAddr>,
    on_battery: Option<bool>,
) -> Result<PoolWorkerMode, PoolError> {
    let pool = super::of(daemon)?;
    let changing = pool.worker.changing.lock().await;
    let mut state = pool.worker.state();
    state.enabled = enabled;
    state.on_battery = on_battery.unwrap_or(state.on_battery);
    let event = if enabled {
        state.paused = false;
        let now = pool.worker.address();
        let opened = if now.is_some() && listen.is_none_or(|listen| Some(listen) == now) {
            None
        } else {
            Some(match listen {
                Some(address) => listener::open(daemon, &pool, address).await?,
                None => open_saved(daemon, &pool, state.listen).await?,
            })
        };
        if let Some(opened) = &opened {
            state.listen = Some(opened.address);
        }
        save(daemon, &state).await?;
        let mut inner = lock(&pool.worker.inner);
        inner.state = state;
        if opened.is_some() {
            inner.listening = opened;
        }
        Event::WorkerOn
    } else {
        // The listener first, then its channels: see `Pool::open_channel`.
        {
            let mut inner = lock(&pool.worker.inner);
            inner.listening = None;
            inner.state = state.clone();
        }
        pool.close_listeners_channels();
        save(daemon, &state).await?;
        Event::WorkerOff
    };
    pool.audit.record(event, None, None);
    drop(changing);
    Ok(describe(daemon, &pool))
}

/// Takes no work until resumed, or takes it again. The channels stay open. A pause holds for this
/// daemon even when it could not be saved.
pub async fn pause(daemon: &Arc<DaemonState>, paused: bool) -> Result<PoolWorkerMode, PoolError> {
    let pool = super::of(daemon)?;
    let changing = pool.worker.changing.lock().await;
    let mut state = pool.worker.state();
    state.paused = paused;
    if paused {
        lock(&pool.worker.inner).state = state.clone();
    }
    save(daemon, &state).await?;
    lock(&pool.worker.inner).state = state;
    drop(changing);
    Ok(describe(daemon, &pool))
}

/// Worker mode as it is.
pub fn status(daemon: &Arc<DaemonState>) -> Result<PoolWorkerMode, PoolError> {
    let pool = super::of(daemon)?;
    Ok(describe(daemon, &pool))
}

fn describe(daemon: &DaemonState, pool: &Pool) -> PoolWorkerMode {
    let state = pool.worker.state();
    let address = pool.worker.address();
    PoolWorkerMode {
        enabled: address.is_some(),
        addresses: address
            .map(pairing::lan_addresses)
            .unwrap_or_default()
            .iter()
            .map(ToString::to_string)
            .collect(),
        paused: state.paused,
        on_battery: state.on_battery,
        unavailable: availability::unavailable(daemon, &pool.worker),
    }
}

fn file(daemon: &DaemonState) -> PathBuf {
    daemon.data_dir().join("pool").join(FILE)
}

/// Runs `work` where it may block: the secret store may ask the system's.
async fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, PoolError> + Send + 'static,
) -> Result<T, PoolError> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|error| Err(PoolError::Worker(error.to_string())))
}

async fn save(daemon: &DaemonState, state: &State) -> Result<(), PoolError> {
    let (file, state) = (file(daemon), state.clone());
    let secrets = Arc::clone(daemon.secrets());
    off_thread(move || store(&file, secrets.as_ref(), &state)).await
}

fn digest(text: &[u8]) -> String {
    hex(&Sha256::digest(text))
}

/// Saves `state`. Stopped between its two steps it leaves a file that turns nothing on.
fn store(file: &Path, secrets: &dyn SecretStore, state: &State) -> Result<(), PoolError> {
    let write = || -> std::io::Result<Vec<u8>> {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_vec_pretty(state)?;
        imperium_api::fs::replace_file(file, file.with_extension("tmp"), &text)?;
        Ok(text)
    };
    let text = write().map_err(|source| PoolError::Records {
        path: file.to_path_buf(),
        source,
    })?;
    secrets
        .store(&SecretName::internal(DIGEST_SECRET), &digest(&text))
        .map_err(|error| PoolError::Worker(error.to_string()))
}

/// What [`store`] saved last; `None` when the file is another one.
fn load(file: &Path, secrets: &dyn SecretStore) -> Result<Option<State>, PoolError> {
    let text = std::fs::read(file).map_err(|source| PoolError::Records {
        path: file.to_path_buf(),
        source,
    })?;
    let saved = secrets
        .load(&SecretName::internal(DIGEST_SECRET))
        .map_err(|error| PoolError::Worker(error.to_string()))?;
    if saved != Some(digest(&text)) {
        return Ok(None);
    }
    Ok(serde_json::from_slice(&text).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_config::MemorySecrets;

    #[test]
    fn only_the_file_saved_last_is_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pool").join(FILE);
        let secrets = MemorySecrets::new();
        let on = State {
            enabled: true,
            listen: Some("192.168.1.20:7700".parse().unwrap()),
            ..State::default()
        };
        store(&file, &secrets, &on).unwrap();
        assert_eq!(load(&file, &secrets).unwrap(), Some(on.clone()));
        let old = std::fs::read(&file).unwrap();

        let off = State {
            enabled: false,
            ..on
        };
        store(&file, &secrets, &off).unwrap();
        assert_eq!(load(&file, &secrets).unwrap(), Some(off));

        // Put back as it was while worker mode was on, or edited.
        std::fs::write(&file, &old).unwrap();
        assert_eq!(load(&file, &secrets).unwrap(), None);
        std::fs::write(&file, r#"{"enabled": true}"#).unwrap();
        assert_eq!(load(&file, &secrets).unwrap(), None);
        // Nothing vouches for a file on another computer.
        std::fs::write(&file, &old).unwrap();
        assert_eq!(load(&file, &MemorySecrets::new()).unwrap(), None);
    }
}
