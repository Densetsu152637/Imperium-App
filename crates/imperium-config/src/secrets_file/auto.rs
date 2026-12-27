//! The store that picks the OS keychain or the sealed file, and the record of that choice.

use super::private_file::{create_private_dir, write_private_atomically};
use super::{FileSecrets, PASSPHRASE_FILE_ENV};
use crate::paths::Paths;
use crate::secrets::KeychainSecrets;
use crate::secrets::SecretError;
use crate::secrets::SecretName;
use crate::secrets::SecretStore;
use crate::secrets::Unguarded;
use crate::secrets_bounded::BoundedSecrets;
use std::fmt;
use std::fs;
use std::path::Path;
use std::sync::Arc;

/// Which store is holding secrets. Decided once when the store is opened and then kept: a
/// keychain that fails later is an error to report, never a reason to start writing secrets to
/// a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretBackend {
    /// The OS keychain.
    Keychain,
    /// The encrypted file: no keychain is available. Weaker than a keychain.
    EncryptedFile,
}

/// What [`AutoSecrets::migrate`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MigrationReport {
    /// Secrets moved from the encrypted file into the keychain.
    pub moved: usize,
}

/// The secret store the daemon and the CLI use: the OS keychain when there is one, otherwise the
/// encrypted file. The daemon makes the choice once, at [`AutoSecrets::open_daemon`], records it,
/// and the CLI follows the record; it is made only on Linux (the only
/// platform where a keychain can be missing); everywhere else the keychain is the only store.
/// When the daemon finds a keychain at a later start, secrets left in the file move into it
/// ([`AutoSecrets::migrate`]); until then a copy still in the file is the one read. On macOS
/// the keychain stays the only store, but each call to it is time-limited ([`BoundedSecrets`]) and
/// a call that times out fails as an unavailable keychain, so a daemon with no GUI session cannot
/// hang on it.
pub struct AutoSecrets {
    pub(super) keychain: Arc<dyn SecretStore>,
    pub(super) file: FileSecrets,
    pub(super) backend: SecretBackend,
    pub(super) notice: Option<String>,
}

impl fmt::Debug for AutoSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AutoSecrets")
            .field("backend", &self.backend)
            .field("file", &self.file)
            .finish_non_exhaustive()
    }
}

/// The name the backend detection reads, which nobody writes: one of Imperium's own, so no
/// user-facing name can collide with it.
pub(super) const KEYCHAIN_PROBE: &str = "imperium.keychain-probe";

/// Decides which store to use: on Linux, the keychain when reading a name nobody writes does not
/// report the keychain as missing; on every other platform, always the keychain.
pub(crate) fn detect_backend(keychain: &dyn SecretStore) -> SecretBackend {
    if !cfg!(target_os = "linux") {
        return SecretBackend::Keychain;
    }
    match keychain.load(&SecretName::internal(KEYCHAIN_PROBE)) {
        Err(error) if error.is_keychain_unavailable() => SecretBackend::EncryptedFile,
        _ => SecretBackend::Keychain,
    }
}

/// Who is opening the store. The daemon decides the backend and records it; every other process
/// follows the record, so the CLI and the daemon cannot keep secrets in different places.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Opener {
    Daemon,
    Client,
}

/// The backend to use: the daemon's own detection; a client follows the daemon's record when
/// there is one and detects for itself only when there is none.
pub(super) fn choose_backend(
    opener: Opener,
    recorded: Option<SecretBackend>,
    detected: SecretBackend,
) -> SecretBackend {
    match opener {
        Opener::Daemon => detected,
        Opener::Client => recorded.unwrap_or(detected),
    }
}

pub(super) fn read_backend_record(path: &Path) -> Option<SecretBackend> {
    match fs::read_to_string(path).ok()?.trim() {
        "file" => Some(SecretBackend::EncryptedFile),
        "keychain" => Some(SecretBackend::Keychain),
        _ => None,
    }
}

pub(super) fn write_backend_record(path: &Path, backend: SecretBackend) -> Result<(), SecretError> {
    let text = match backend {
        SecretBackend::Keychain => "keychain\n",
        SecretBackend::EncryptedFile => "file\n",
    };
    if let Some(parent) = path.parent() {
        create_private_dir(parent)?;
    }
    // Not a secret, but written like one: a new owner-only temporary file renamed into place,
    // which replaces a symbolic link at the path instead of following it.
    write_private_atomically(path, text.as_bytes())
}

/// The record's text when the daemon reads secrets from the read-only directory store
/// (`secrets.store = "directory"`).
pub(super) const DIRECTORY_RECORD: &str = "directory";

/// Records in the data folder (`secrets.backend`) that the daemon uses the read-only directory
/// store, so `imperium secret` follows it and refuses writes instead of opening the keychain or
/// the encrypted file. Called by the daemon at start.
pub fn record_directory_backend(paths: &Paths) -> Result<(), SecretError> {
    let path = paths.data_dir().join("secrets.backend");
    if let Some(parent) = path.parent() {
        create_private_dir(parent)?;
    }
    write_private_atomically(
        &path,
        format!(
            "{DIRECTORY_RECORD}
"
        )
        .as_bytes(),
    )
}

/// Whether the daemon recorded the read-only directory store.
pub fn directory_backend_recorded(paths: &Paths) -> bool {
    fs::read_to_string(paths.data_dir().join("secrets.backend"))
        .is_ok_and(|text| text.trim() == DIRECTORY_RECORD)
}

/// Removes a record of the directory store, when the daemon starts with another store (so the CLI
/// does not keep following a record that is no longer true).
pub fn forget_directory_backend(paths: &Paths) {
    if directory_backend_recorded(paths) {
        let _ = fs::remove_file(paths.data_dir().join("secrets.backend"));
    }
}

/// The OS keychain. On macOS every call is bounded in time ([`BoundedSecrets`]): a daemon under
/// launchd with no logged-in GUI session would otherwise block forever on the login keychain, and
/// with it every Ratio session start. A timeout reports the store unavailable, so Ratio keeps its
/// state in memory. Elsewhere the keychain is used directly, as before.
pub(super) fn os_keychain() -> Arc<dyn SecretStore> {
    if cfg!(target_os = "macos") {
        Arc::new(BoundedSecrets::new(Arc::new(KeychainSecrets)))
    } else {
        Arc::new(KeychainSecrets)
    }
}

impl AutoSecrets {
    /// For the daemon: decides the backend now, records it in the data folder (`secrets.backend`)
    /// for the CLI to follow, and keeps it. Fails when passphrase mode is asked for and the
    /// passphrase file cannot be read.
    pub fn open_daemon(paths: &Paths) -> Result<Self, SecretError> {
        AutoSecrets::open_as(paths, Opener::Daemon)
    }

    /// For every other process: follows the daemon's recorded backend, or detects one when the
    /// daemon has not recorded any.
    pub fn open(paths: &Paths) -> Result<Self, SecretError> {
        AutoSecrets::open_as(paths, Opener::Client)
    }

    fn open_as(paths: &Paths, opener: Opener) -> Result<Self, SecretError> {
        let keychain = os_keychain();
        let detected = detect_backend(keychain.as_ref());
        let record_path = paths.data_dir().join("secrets.backend");
        // Only Linux can lack a keychain, so only Linux has anything to record or follow.
        let recorded = if cfg!(target_os = "linux") {
            read_backend_record(&record_path)
        } else {
            None
        };
        let backend = choose_backend(opener, recorded, detected);
        let mut notice = None;
        if opener == Opener::Daemon && cfg!(target_os = "linux") {
            if let Err(error) = write_backend_record(&record_path, backend) {
                tracing::warn!(%error, "could not record which secret store the daemon uses; the CLI will detect one itself");
            }
        } else if opener == Opener::Client && cfg!(target_os = "linux") {
            if let Some(recorded) = recorded {
                if recorded != detected {
                    notice = Some(format!(
                        "the daemon uses the {} for secrets but this process would pick the {}; following the daemon",
                        backend_name(recorded),
                        backend_name(detected)
                    ));
                }
            } else if backend == SecretBackend::EncryptedFile
                && paths.daemon_endpoint_file().exists()
            {
                notice = Some(
                    "a daemon may be running that uses the OS keychain, which would not see secrets saved to the encrypted file until it restarts"
                        .to_string(),
                );
            }
        }
        let mut auto = AutoSecrets::with_parts(keychain, FileSecrets::for_paths(paths)?, backend);
        auto.notice = notice;
        Ok(auto)
    }

    pub fn with_parts(
        keychain: Arc<dyn SecretStore>,
        file: FileSecrets,
        backend: SecretBackend,
    ) -> Self {
        AutoSecrets {
            keychain,
            file,
            backend,
            notice: None,
        }
    }

    /// The encrypted file's location.
    pub fn file_path(&self) -> &Path {
        self.file.path()
    }

    /// The store in use, as decided at open.
    pub fn backend(&self) -> SecretBackend {
        self.backend
    }

    /// A warning about this process and the daemon using different stores, when they would.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Moves every secret in the encrypted file into the keychain, when the keychain is the
    /// store in use; run by the daemon at start, and only there. The file's copy wins: it is the
    /// newer one, since a write that reaches the keychain removes any file copy first or fails.
    pub fn migrate(&self) -> Result<MigrationReport, SecretError> {
        if self.backend != SecretBackend::Keychain || !self.file.exists() {
            return Ok(MigrationReport::default());
        }
        let moved = self
            .file
            .drain_into(self.keychain.as_ref())
            .map_err(|error| self.leftover(error))?;
        Ok(MigrationReport { moved })
    }

    /// Re-encrypts the fallback file under a new key or passphrase ([`FileSecrets::rekey`]);
    /// refused while the keychain is the store in use.
    pub fn rekey(&self, new_passphrase_file: Option<&Path>) -> Result<usize, SecretError> {
        if self.backend != SecretBackend::EncryptedFile {
            return Err(SecretError::File(
                "secrets are kept in the OS keychain, so there is no file key to change"
                    .to_string(),
            ));
        }
        self.file.rekey(new_passphrase_file)
    }

    /// Adds what to do to an error from the leftover secret file while the keychain is in use.
    fn leftover(&self, error: SecretError) -> SecretError {
        match error {
            SecretError::File(message) => SecretError::File(format!(
                "{message}. The OS keychain is in use but the older encrypted file {} cannot be used: set {PASSPHRASE_FILE_ENV} to its passphrase file if it was made with a passphrase, or delete it if you no longer need the secrets in it",
                self.file.path().display()
            )),
            other => other,
        }
    }

    /// The warning to show wherever the fallback is in use.
    pub fn fallback_warning(&self) -> String {
        let how = if std::env::var_os(PASSPHRASE_FILE_ENV).is_some_and(|value| !value.is_empty()) {
            "under a key derived from the passphrase file (Argon2id)"
        } else {
            "under a key file next to it, which any program running as you can read"
        };
        format!(
            "no OS keychain is available, so secrets are kept in {} encrypted {how}; this is weaker than a keychain. They move into the keychain at the daemon's next start once one is available",
            self.file.path().display()
        )
    }
}

pub(super) fn backend_name(backend: SecretBackend) -> &'static str {
    match backend {
        SecretBackend::Keychain => "OS keychain",
        SecretBackend::EncryptedFile => "encrypted file",
    }
}

impl crate::secrets::Sealed for AutoSecrets {}

impl SecretStore for AutoSecrets {
    fn kept_inside(&self, folder: &std::path::Path) -> bool {
        self.backend == SecretBackend::EncryptedFile && self.file.kept_inside(folder)
    }

    /// The encrypted file's names while it is the store in use, or while a leftover one is still
    /// read before the keychain, which itself cannot list. A leftover file that cannot be read
    /// is ignored, as it is for a load.
    fn stored_names(&self) -> Result<Option<Vec<SecretName>>, SecretError> {
        if self.backend == SecretBackend::EncryptedFile {
            return self.file.stored_names();
        }
        if !self.file.exists() {
            return Ok(None);
        }
        Ok(self.file.names().map(Some).unwrap_or_else(|error| {
            tracing::warn!(%error, "the leftover encrypted secret file could not be listed");
            None
        }))
    }

    fn load_raw(
        &self,
        name: &SecretName,
        guard: &Unguarded,
    ) -> Result<Option<String>, SecretError> {
        if self.backend == SecretBackend::EncryptedFile {
            return self.file.load_raw(name, guard);
        }
        // A copy still in the file is the newer one (see `migrate`); reading never moves it.
        if self.file.exists() {
            match self.file.load_raw(name, guard) {
                Ok(Some(value)) => return Ok(Some(value)),
                Ok(None) => {}
                Err(error) => {
                    // The keychain is the store in use; an unreadable leftover file does not
                    // make a secret that is not in the keychain exist.
                    tracing::warn!(%error, secret = %name, "the encrypted secret file could not be read, so it is ignored for this secret");
                }
            }
        }
        self.keychain.load_raw(name, guard)
    }

    fn store_raw(
        &self,
        name: &SecretName,
        value: &str,
        guard: &Unguarded,
    ) -> Result<(), SecretError> {
        if self.backend == SecretBackend::EncryptedFile {
            return self.file.store_raw(name, value, guard);
        }
        self.keychain.store_raw(name, value, guard)?;
        // An older copy in the file would be read in preference to this one, so the write has
        // not taken effect until it is gone: report a failure to remove it.
        if self.file.exists() {
            self.file
                .delete_raw(name, guard)
                .map_err(|error| self.leftover(error))?;
        }
        Ok(())
    }

    fn delete_raw(&self, name: &SecretName, guard: &Unguarded) -> Result<bool, SecretError> {
        if self.backend == SecretBackend::EncryptedFile {
            return self.file.delete_raw(name, guard);
        }
        let in_keychain = self.keychain.delete_raw(name, guard)?;
        let in_file = if self.file.exists() {
            self.file
                .delete_raw(name, guard)
                .map_err(|error| self.leftover(error))?
        } else {
            false
        };
        Ok(in_keychain || in_file)
    }
}
