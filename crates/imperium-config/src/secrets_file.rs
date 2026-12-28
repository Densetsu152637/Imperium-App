//! The fallback secret store for machines with no OS keychain, such as headless Linux without a
//! Secret Service. Every secret lives in one file, encrypted at rest with XChaCha20-Poly1305;
//! nothing is ever written in plaintext.
//!
//! The key comes from one of two places:
//!
//! - **A key file** (the default): 32 random bytes in `secrets.key`, created on first use with
//!   mode `0600` on Unix. It needs no prompt, so an unattended daemon can start. It protects the
//!   secrets file when only that file leaks (a backup, a synced folder, a pasted listing), but
//!   anyone who can read both files as the same user can decrypt everything.
//! - **A passphrase**, read from the file named by `IMPERIUM_SECRETS_PASSPHRASE_FILE` and
//!   stretched with Argon2id. Without the passphrase nothing can be decrypted, so it is the
//!   stronger choice. The environment holds only the path: a passphrase in the environment would
//!   be inherited by every program the daemon starts for an agent.
//!
//! Either way this is weaker than an OS keychain, which also guards against other processes of
//! the same user; [`AutoSecrets`] says so when it falls back.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use chacha20poly1305::XNonce;
use chacha20poly1305::aead::Aead;
use chacha20poly1305::aead::Payload;
use chacha20poly1305::{KeyInit, XChaCha20Poly1305};
use zeroize::Zeroizing;

use crate::paths::Paths;
use crate::secrets::SecretError;
use crate::secrets::SecretName;
use crate::secrets::SecretStore;
use crate::secrets::Unguarded;

/// The environment variable naming a file that holds the passphrase, which selects passphrase
/// mode. The variable holds a path, never the passphrase itself: a passphrase in the
/// environment would be inherited by every program the daemon starts for an agent.
pub const PASSPHRASE_FILE_ENV: &str = "IMPERIUM_SECRETS_PASSPHRASE_FILE";

/// Where the file store's key comes from.
#[derive(Clone)]
pub enum KeySource {
    /// A 32-byte key file, created next to the secrets on first use.
    KeyFile(PathBuf),
    /// A passphrase, stretched with Argon2id.
    Passphrase(Arc<Zeroizing<String>>),
}

impl fmt::Debug for KeySource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeySource::KeyFile(path) => f.debug_tuple("KeyFile").field(path).finish(),
            KeySource::Passphrase(_) => f.write_str("Passphrase(..)"),
        }
    }
}

/// A derived key and the serialized header it was derived for.
type DerivedKey = (Vec<u8>, Zeroizing<[u8; KEY_LEN]>);

/// Secrets in one encrypted file. Safe to use from several processes: each change takes an
/// exclusive lock, rereads the file, and replaces it atomically.
pub struct FileSecrets {
    path: PathBuf,
    source: KeySource,
    cost: KdfCost,
    /// The last derived key and the header it was derived for, so a passphrase is stretched
    /// once per file rather than once per call.
    cache: Mutex<Option<DerivedKey>>,
}

impl fmt::Debug for FileSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileSecrets")
            .field("path", &self.path)
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

impl FileSecrets {
    /// The store for these paths: `secrets.enc` and `secrets.key` in the data directory, in
    /// passphrase mode when [`PASSPHRASE_FILE_ENV`] names a file holding the passphrase.
    pub fn for_paths(paths: &Paths) -> Result<Self, SecretError> {
        let passphrase_file = std::env::var_os(PASSPHRASE_FILE_ENV)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        // Off Linux the OS keychain is the only store and this file is never used.
        let passphrase_file = if cfg!(target_os = "linux") {
            passphrase_file
        } else {
            if passphrase_file.is_some() {
                tracing::warn!(
                    "{PASSPHRASE_FILE_ENV} is ignored: this platform always uses its OS keychain"
                );
            }
            None
        };
        FileSecrets::for_paths_with(paths, passphrase_file.as_deref())
    }

    /// Like [`FileSecrets::for_paths`] with the passphrase file given rather than read from the
    /// environment.
    pub fn for_paths_with(
        paths: &Paths,
        passphrase_file: Option<&Path>,
    ) -> Result<Self, SecretError> {
        let source = match passphrase_file {
            Some(file) => KeySource::Passphrase(Arc::new(read_passphrase(file)?)),
            None => KeySource::KeyFile(paths.data_dir().join("secrets.key")),
        };
        Ok(FileSecrets::new(
            paths.data_dir().join("secrets.enc"),
            source,
        ))
    }

    pub fn new(path: PathBuf, source: KeySource) -> Self {
        FileSecrets {
            path,
            source,
            cost: DEFAULT_KDF,
            cache: Mutex::new(None),
        }
    }

    /// Cheap Argon2id settings so tests do not spend 64 MiB per call.
    #[cfg(test)]
    fn with_test_cost(mut self) -> Self {
        self.cost = KdfCost {
            memory_kib: MIN_MEMORY_KIB,
            iterations: 1,
            lanes: 1,
        };
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the encrypted file exists (it may still be empty or unreadable).
    pub fn exists(&self) -> bool {
        self.path.exists()
    }

    /// The names of the stored secrets.
    pub fn names(&self) -> Result<Vec<SecretName>, SecretError> {
        Ok(self
            .read()?
            .into_keys()
            .filter_map(|name| SecretName::stored(&name))
            .collect())
    }

    /// Moves every secret into `target` and removes them from this file; stops at the first
    /// failure, leaving the unmoved ones here. Returns how many moved.
    pub(crate) fn drain_into(&self, target: &dyn SecretStore) -> Result<usize, SecretError> {
        let _guard = self.lock()?;
        let mut map = self.read()?;
        let mut moved = 0;
        let mut failure = None;
        for (name, value) in map.clone() {
            let Some(secret_name) = SecretName::stored(&name) else {
                continue;
            };
            let guard = Unguarded::new();
            let stored = if crate::ratio_keys::is_ratio_key(&secret_name) {
                // Data folders hold files sealed under the target's key: it stays beside this one.
                crate::ratio_keys::add_ratio_key(target, &value, &guard)
            } else {
                // The file's copy is the newer one, so it replaces whatever the target holds.
                target.store_raw(&secret_name, &value, &guard)
            };
            match stored {
                Ok(()) => {
                    map.remove(&name);
                    moved += 1;
                }
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
        }
        if moved > 0 {
            self.commit(&map)?;
        }
        match failure {
            Some(error) => Err(error),
            None => Ok(moved),
        }
    }

    fn lock(&self) -> Result<fs::File, SecretError> {
        if let Some(parent) = self.path.parent() {
            create_private_dir(parent)?;
        }
        let lock_path = self.path.with_extension("lock");
        let mut options = fs::OpenOptions::new();
        options.create(true).truncate(false).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options
            .open(&lock_path)
            .map_err(|error| io_error("lock", &lock_path, &error))?;
        file.lock()
            .map_err(|error| io_error("lock", &lock_path, &error))?;
        self.settle_rekey()?;
        Ok(file)
    }

    fn read(&self) -> Result<BTreeMap<String, String>, SecretError> {
        // A reader takes no lock, so a rekey can finish between the file and the key being
        // read; reading both again settles it.
        let mut retries = match self.source {
            KeySource::KeyFile(_) => 2,
            KeySource::Passphrase(_) => 0,
        };
        loop {
            match self.read_current() {
                Err(_) if retries > 0 => retries -= 1,
                result => return result,
            }
        }
    }

    fn read_current(&self) -> Result<BTreeMap<String, String>, SecretError> {
        let envelope = match self.envelope()? {
            Some(envelope) => envelope,
            None => return Ok(BTreeMap::new()),
        };
        let current = self
            .key_for(&envelope.kdf, false)
            .and_then(|key| self.decrypt(&envelope, &key));
        match (current, &self.source) {
            (Err(error), KeySource::KeyFile(path)) => {
                // An interrupted rekey leaves the file under the key still waiting in `.new`.
                read_key_file(&rekey::pending_key(path), false)
                    .and_then(|key| self.decrypt(&envelope, &key))
                    .map_err(|_| error)
            }
            (current, _) => current,
        }
    }

    fn read_with(&self, key: &[u8; KEY_LEN]) -> Result<BTreeMap<String, String>, SecretError> {
        match self.envelope()? {
            Some(envelope) => self.decrypt(&envelope, key),
            None => Ok(BTreeMap::new()),
        }
    }

    fn envelope(&self) -> Result<Option<Envelope>, SecretError> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(None);
            }
            Err(error) => return Err(io_error("read", &self.path, &error)),
        };
        let envelope = parse_envelope(&text, &self.path)?;
        if envelope.version != FORMAT_VERSION {
            return Err(file_error(format!(
                "{} has format version {}, which this build cannot read",
                self.path.display(),
                envelope.version
            )));
        }
        Ok(Some(envelope))
    }

    fn decrypt(
        &self,
        envelope: &Envelope,
        key: &[u8; KEY_LEN],
    ) -> Result<BTreeMap<String, String>, SecretError> {
        let nonce = decode(&envelope.nonce, "nonce")?;
        let ciphertext = decode(&envelope.ciphertext, "ciphertext")?;
        if nonce.len() != NONCE_LEN {
            return Err(file_error("the secret file's nonce is the wrong length"));
        }
        let aad = Envelope::associated_data(envelope.version, &envelope.kdf);
        let plain = XChaCha20Poly1305::new_from_slice(&key[..])
            .map_err(|_| file_error("the secret file's key is the wrong length"))?
            .decrypt(
                &XNonce::try_from(&nonce[..])
                    .map_err(|_| file_error("the secret file's nonce is the wrong length"))?,
                Payload {
                    msg: &ciphertext,
                    aad: &aad,
                },
            )
            .map(Zeroizing::new)
            .map_err(|_| {
                file_error(match self.source {
                    KeySource::KeyFile(_) => {
                        "could not decrypt the secret file: the key file does not match it, or the file was modified"
                    }
                    KeySource::Passphrase(_) => {
                        "could not decrypt the secret file: wrong passphrase, or the file was modified"
                    }
                })
            })?;
        serde_json::from_slice(&plain)
            .map_err(|error| file_error(format!("the decrypted secrets are malformed: {error}")))
    }

    fn write(&self, map: &BTreeMap<String, String>) -> Result<(), SecretError> {
        // Keep an existing file's KDF header (and so its salt); make a fresh one otherwise.
        let existing = self.existing_kdf()?;
        let may_create = existing.is_none();
        let kdf = match existing {
            Some(kdf) => kdf,
            None => self.new_kdf()?,
        };
        let key = self.key_for(&kdf, may_create)?;
        self.seal(map, kdf, &key)
    }

    /// Encrypts the map under `key` and replaces the file atomically.
    fn seal(
        &self,
        map: &BTreeMap<String, String>,
        kdf: KdfHeader,
        key: &[u8; KEY_LEN],
    ) -> Result<(), SecretError> {
        let plain = Zeroizing::new(
            serde_json::to_vec(map)
                .map_err(|error| file_error(format!("could not encode the secrets: {error}")))?,
        );
        // A fresh random nonce per write; 192 bits make a repeat negligible.
        let mut nonce = [0u8; NONCE_LEN];
        fill_random(&mut nonce)?;
        let aad = Envelope::associated_data(FORMAT_VERSION, &kdf);
        let ciphertext = XChaCha20Poly1305::new_from_slice(&key[..])
            .map_err(|_| file_error("the secret file's key is the wrong length"))?
            .encrypt(
                &XNonce::try_from(&nonce[..])
                    .map_err(|_| file_error("the secret file's nonce is the wrong length"))?,
                Payload {
                    msg: &plain,
                    aad: &aad,
                },
            )
            .map_err(|_| file_error("could not encrypt the secrets"))?;
        let envelope = Envelope {
            version: FORMAT_VERSION,
            kdf,
            nonce: BASE64.encode(nonce),
            ciphertext: BASE64.encode(ciphertext),
        };
        let text = serde_json::to_vec_pretty(&envelope)
            .map_err(|error| file_error(format!("could not encode the secret file: {error}")))?;
        write_private_atomically(&self.path, &text)
    }

    fn existing_kdf(&self) -> Result<Option<KdfHeader>, SecretError> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error("read", &self.path, &error)),
        };
        let envelope = parse_envelope(&text, &self.path)?;
        Ok(Some(envelope.kdf))
    }

    fn new_kdf(&self) -> Result<KdfHeader, SecretError> {
        Ok(match self.source {
            KeySource::KeyFile(_) => KdfHeader::Keyfile,
            KeySource::Passphrase(_) => {
                let mut salt = [0u8; SALT_LEN];
                fill_random(&mut salt)?;
                KdfHeader::Argon2id {
                    salt: BASE64.encode(salt),
                    cost: self.cost,
                }
            }
        })
    }

    /// The 32-byte key for a file with this header. `may_create` lets a key file be made, which
    /// is only safe while no secrets file exists: a fresh key could never open an old file, so
    /// a missing key file next to existing secrets is an error, not something to quietly replace.
    fn key_for(
        &self,
        kdf: &KdfHeader,
        may_create: bool,
    ) -> Result<Zeroizing<[u8; KEY_LEN]>, SecretError> {
        match (&self.source, kdf) {
            (KeySource::KeyFile(path), KdfHeader::Keyfile) => read_key_file(path, may_create),
            (KeySource::Passphrase(passphrase), KdfHeader::Argon2id { salt, cost }) => {
                let id = serde_json::to_vec(kdf).unwrap_or_default();
                let mut cache = self
                    .cache
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if let Some((cached_id, key)) = cache.as_ref()
                    && *cached_id == id
                {
                    return Ok(key.clone());
                }
                let salt = decode(salt, "salt")?;
                let key = derive_key(passphrase.as_bytes(), &salt, *cost)?;
                *cache = Some((id, key.clone()));
                Ok(key)
            }
            (KeySource::KeyFile(_), KdfHeader::Argon2id { .. }) => Err(file_error(format!(
                "the secret file is encrypted with a passphrase; set {PASSPHRASE_FILE_ENV} to open it"
            ))),
            (KeySource::Passphrase(_), KdfHeader::Keyfile) => Err(file_error(format!(
                "the secret file is encrypted with a key file; unset {PASSPHRASE_FILE_ENV} to open it"
            ))),
        }
    }

    /// Writes the map, or removes the file when nothing is left in it.
    fn commit(&self, map: &BTreeMap<String, String>) -> Result<(), SecretError> {
        if map.is_empty() {
            match fs::remove_file(&self.path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(io_error("remove", &self.path, &error)),
            }
        } else {
            self.write(map)
        }
    }
}

/// The passphrase in `file`, which must be private and not empty.
fn read_passphrase(file: &Path) -> Result<Zeroizing<String>, SecretError> {
    let bytes = read_private_file(file)?.ok_or_else(|| {
        file_error(format!(
            "the passphrase file {} does not exist",
            file.display()
        ))
    })?;
    let text = std::str::from_utf8(&bytes).map_err(|_| {
        file_error(format!(
            "the passphrase file {} is not UTF-8",
            file.display()
        ))
    })?;
    let passphrase = text.trim_end_matches(['\r', '\n']);
    if passphrase.is_empty() {
        return Err(file_error(format!(
            "the passphrase file {} is empty",
            file.display()
        )));
    }
    Ok(Zeroizing::new(passphrase.to_string()))
}

impl crate::secrets::Sealed for FileSecrets {}

impl SecretStore for FileSecrets {
    fn kept_inside(&self, folder: &Path) -> bool {
        self.path.starts_with(folder)
    }

    fn stored_names(&self) -> Result<Option<Vec<SecretName>>, SecretError> {
        self.names().map(Some)
    }

    fn load_raw(&self, name: &SecretName, _: &Unguarded) -> Result<Option<String>, SecretError> {
        Ok(self.read()?.get(name.as_str()).cloned())
    }

    fn store_raw(&self, name: &SecretName, value: &str, _: &Unguarded) -> Result<(), SecretError> {
        if value.is_empty() {
            return Err(SecretError::EmptyValue);
        }
        let _guard = self.lock()?;
        let mut map = self.read()?;
        map.insert(name.as_str().to_string(), value.to_string());
        self.write(&map)
    }

    fn delete_raw(&self, name: &SecretName, _: &Unguarded) -> Result<bool, SecretError> {
        let _guard = self.lock()?;
        let mut map = self.read()?;
        let existed = map.remove(name.as_str()).is_some();
        if existed {
            self.commit(&map)?;
        }
        Ok(existed)
    }
}

mod auto;
mod envelope;
mod private_file;
mod rekey;
#[cfg(test)]
mod tests;

pub use auto::{
    AutoSecrets, MigrationReport, SecretBackend, directory_backend_recorded,
    forget_directory_backend, record_directory_backend,
};
#[cfg(test)]
use envelope::MIN_MEMORY_KIB;
use envelope::{
    DEFAULT_KDF, Envelope, FORMAT_VERSION, KEY_LEN, KdfCost, KdfHeader, NONCE_LEN, SALT_LEN,
    decode, derive_key, parse_envelope,
};
use private_file::{io_error, read_key_file, read_private_file};

pub(crate) use envelope::fill_random;
pub(crate) use private_file::{create_private_dir, file_error, write_private_atomically};
