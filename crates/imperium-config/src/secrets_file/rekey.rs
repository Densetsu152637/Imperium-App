//! Changing the file store's key or passphrase without ever leaving the secrets unopenable.
//!
//! A passphrase store changes one file, replaced atomically. A key-file store changes two, so
//! the order is: the new key to `secrets.key.new`, then the secrets file under it, then the
//! rename of the new key over the old one. Readers try `.new` when the current key fails, and
//! whoever takes the lock next finishes or discards an interrupted rekey.

use super::envelope::KEY_LEN;
use super::private_file::{io_error, read_key_file};
use super::{
    FileSecrets, KdfHeader, KeySource, create_private_dir, file_error, fill_random,
    read_passphrase, write_private_atomically,
};
use crate::secrets::SecretError;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use zeroize::Zeroizing;

/// A point at which a test can stop a rekey, as a crash there would.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RekeyStep {
    Start,
    NewKeyWritten,
    SecretsWritten,
}

/// Where the next key waits while the secrets file is being rewritten under it.
pub(super) fn pending_key(key: &Path) -> PathBuf {
    let mut name = key.as_os_str().to_owned();
    name.push(".new");
    PathBuf::from(name)
}

impl FileSecrets {
    /// Re-encrypts every secret under a new key (a key-file store, `new_passphrase_file` must be
    /// `None`) or a new passphrase (a passphrase store, which needs the file). The current key or
    /// passphrase must open the secrets; otherwise nothing changes. Returns how many secrets
    /// are stored.
    pub fn rekey(&self, new_passphrase_file: Option<&Path>) -> Result<usize, SecretError> {
        self.rekey_with(new_passphrase_file, &|_| Ok(()))
    }

    pub(super) fn rekey_with(
        &self,
        new_passphrase_file: Option<&Path>,
        checkpoint: &dyn Fn(RekeyStep) -> Result<(), SecretError>,
    ) -> Result<usize, SecretError> {
        let new_passphrase = match (&self.source, new_passphrase_file) {
            (KeySource::KeyFile(_), None) => None,
            (KeySource::Passphrase(_), Some(file)) => Some(read_passphrase(file)?),
            (KeySource::KeyFile(_), Some(_)) => {
                return Err(file_error(
                    "this store uses a key file; --new-passphrase-file is only for a passphrase store",
                ));
            }
            (KeySource::Passphrase(_), None) => {
                return Err(file_error(
                    "this store uses a passphrase; give the new one with --new-passphrase-file PATH",
                ));
            }
        };
        let _guard = self.lock()?;
        if !self.exists() {
            return Ok(0);
        }
        // Proves the current key or passphrase before anything is written.
        let map = self.read()?;
        checkpoint(RekeyStep::Start)?;
        match (&self.source, new_passphrase) {
            (KeySource::KeyFile(path), _) => {
                let mut key = Zeroizing::new([0u8; KEY_LEN]);
                fill_random(&mut key[..])?;
                let pending = pending_key(path);
                if let Some(parent) = path.parent() {
                    create_private_dir(parent)?;
                }
                write_private_atomically(&pending, &key[..])?;
                checkpoint(RekeyStep::NewKeyWritten)?;
                self.seal(&map, KdfHeader::Keyfile, &key)?;
                checkpoint(RekeyStep::SecretsWritten)?;
                promote(&pending, path)?;
            }
            (KeySource::Passphrase(_), Some(passphrase)) => {
                let next = FileSecrets {
                    path: self.path.clone(),
                    source: KeySource::Passphrase(Arc::new(passphrase)),
                    cost: self.cost,
                    cache: Mutex::new(None),
                };
                let kdf = next.new_kdf()?;
                let key = next.key_for(&kdf, false)?;
                self.seal(&map, kdf, &key)?;
                checkpoint(RekeyStep::SecretsWritten)?;
            }
            (KeySource::Passphrase(_), None) => unreachable!("refused above"),
        }
        Ok(map.len())
    }

    /// Finishes or discards a key-file rekey that was interrupted. Only call with the lock held.
    pub(super) fn settle_rekey(&self) -> Result<(), SecretError> {
        let KeySource::KeyFile(path) = &self.source else {
            return Ok(());
        };
        let pending = pending_key(path);
        if fs::symlink_metadata(&pending).is_err() {
            return Ok(());
        }
        let current_opens = !self.exists()
            || read_key_file(path, false).is_ok_and(|key| self.read_with(&key).is_ok());
        if current_opens {
            fs::remove_file(&pending).map_err(|error| io_error("remove", &pending, &error))
        } else if read_key_file(&pending, false).is_ok_and(|key| self.read_with(&key).is_ok()) {
            promote(&pending, path)
        } else {
            Ok(())
        }
    }
}

fn promote(pending: &Path, key: &Path) -> Result<(), SecretError> {
    fs::rename(pending, key).map_err(|error| io_error("rename", pending, &error))?;
    #[cfg(unix)]
    {
        if let Some(parent) = key.parent() {
            fs::File::open(parent)
                .and_then(|folder| folder.sync_all())
                .map_err(|error| io_error("sync", parent, &error))?;
        }
    }
    Ok(())
}
