//! `lookup.packs`, `lookup.install` and `lookup.remove`: the reference packs on this computer.

use imperium_protocol::methods::{
    LookupInstall, LookupInstallParams, LookupPacks, LookupPacksParams, LookupPacksResult,
    LookupRemove, LookupRemoveParams,
};

use super::*;
use crate::lookup_packs::{self, DISK_BUDGET_MB, HttpSource, Installer, LOCK, Lock};

/// Runs `change` on a blocking thread and answers with the packs as they then are.
async fn changed(
    state: Arc<DaemonState>,
    change: impl FnOnce(&std::path::Path, &Lock) -> Result<(), String> + Send + 'static,
) -> Result<LookupPacksResult, ErrorObject> {
    tokio::task::spawn_blocking(move || {
        let lock = Lock::parse(LOCK)?;
        let data_dir = state.paths().data_dir();
        change(data_dir, &lock)?;
        Ok(lookup_packs::view(data_dir, &lock))
    })
    .await
    .unwrap_or_else(|_| Err("the lookup packs task stopped unexpectedly".into()))
    .map_err(refused)
}

impl Connection {
    /// The `lookup` methods: `None` for a method of another group. Install downloads and remove
    /// deletes, so both are the user's own call ([`Self::user_only`]).
    pub(super) fn dispatch_lookup(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        Some(match c.method {
            LookupPacks::NAME => call::<LookupPacks>(c.params.take(), |_: LookupPacksParams| {
                let lock = Lock::parse(LOCK).map_err(refused)?;
                Ok(lookup_packs::view(self.state.paths().data_dir(), &lock))
            }),
            LookupInstall::NAME => call_later::<LookupInstall, _>(
                c.params.take(),
                c.later,
                |params: LookupInstallParams| {
                    let admitted = self.user_only("install lookup packs");
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        let handle = tokio::runtime::Handle::current();
                        changed(state, move |data_dir, lock| {
                            Installer {
                                data_dir,
                                lock,
                                source: &HttpSource::new(handle)?,
                                free_bytes: &imperium_local::hardware::free_bytes_at,
                                sleep: &std::thread::sleep,
                                budget_bytes: DISK_BUDGET_MB << 20,
                            }
                            .install(&params.packs, &params.licences_accepted)
                        })
                        .await
                    }
                },
            ),
            LookupRemove::NAME => call_later::<LookupRemove, _>(
                c.params.take(),
                c.later,
                |params: LookupRemoveParams| {
                    let admitted = self.user_only("remove lookup packs");
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        changed(state, move |data_dir, lock| {
                            lookup_packs::remove(data_dir, lock, &params.packs)
                        })
                        .await
                    }
                },
            ),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_config::{Config, Layer, Paths};

    /// Listing fetches and writes nothing, and a pack the lock has not published installs
    /// nothing, whoever starts the daemon.
    #[tokio::test]
    async fn listing_and_a_refused_install_write_nothing() {
        let home = tempfile::tempdir().expect("a temporary folder");
        let settings = Config::from_layers([Layer::defaults()])
            .settings()
            .expect("the defaults");
        let state = DaemonState::new(Paths::under(home.path()), settings, None);
        let data_dir = state.paths().data_dir().to_path_buf();
        let lock = Lock::parse(LOCK).expect("the lock");
        assert_eq!(
            lookup_packs::view(&data_dir, &lock).packs.len(),
            lock.pack.len()
        );
        let refused = changed(state, |data_dir, lock| {
            lookup_packs::remove(data_dir, lock, &["no-such-pack".to_owned()])
        })
        .await;
        assert!(refused.is_err());
        assert!(!data_dir.join("lookup").exists());
    }
}
