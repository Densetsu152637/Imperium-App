//! Secrets live in the OS keychain (Windows Credential Manager, macOS Keychain, or the Linux
//! Secret Service). Configuration refers to them by name only. Code that needs a secret goes
//! through a [`SecretStore`] so the keychain can be replaced, such as by [`MemorySecrets`].

use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;
use std::sync::Mutex;

const KEYCHAIN_SERVICE: &str = "imperium";
const MAX_NAME_LEN: usize = 64;

/// A secret's name: 1–64 characters of lowercase ASCII letters, digits, `.`, `_`, or `-`,
/// starting with a letter or digit.
///
/// Parsing a name (`FromStr`, and so a configuration reference, a protocol param or the
/// `imperium secret` command's argument) refuses Imperium's own secrets
/// ([`crate::reserved_secret`]: `imperium.…` and `api.openai-token`) with
/// [`SecretError::Reserved`], so nothing user-facing can name, store or delete them, in the daemon
/// or in the CLI, which writes the keychain itself. Imperium's own code names them with
/// [`SecretName::internal`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SecretName(String);

impl SecretName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl SecretName {
    /// One of Imperium's own secrets (the OpenAI-compatible API token, the keychain probe, the
    /// Imperium Cloud key), named in Imperium's code. Never call it with a name that came from
    /// outside: user-facing names are parsed, which refuses these.
    ///
    /// # Panics
    ///
    /// When `name` is not a valid name or not a reserved one: a bug in the caller.
    pub fn internal(name: &'static str) -> Self {
        assert!(
            well_formed(name) && crate::reserved_secret(name),
            "{name} is not one of Imperium's own secret names"
        );
        SecretName(name.to_string())
    }

    /// One of Imperium's own secrets whose name is made at run time from a fixed reserved
    /// prefix and an id Imperium made itself (a session's Ratio key). `None` when the name is not
    /// well formed or not a reserved one.
    pub fn internal_owned(name: String) -> Option<Self> {
        (well_formed(&name) && crate::reserved_secret(&name)).then_some(SecretName(name))
    }

    /// A name read back from a store (the encrypted file's keys), which may be one of
    /// Imperium's own: only its form is checked.
    pub(crate) fn stored(name: &str) -> Option<Self> {
        well_formed(name).then(|| SecretName(name.to_string()))
    }
}

/// A configuration file's secret name, read by its form alone (see [`SecretName::stored`]): a
/// reference to one of Imperium's own secrets is left out later, with a warning, instead of
/// failing the whole file.
pub(crate) fn deserialize_stored<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<SecretName, D::Error> {
    let name = <String as serde::Deserialize>::deserialize(deserializer)?;
    SecretName::stored(&name)
        .ok_or_else(|| serde::de::Error::custom(SecretError::InvalidName(name)))
}

/// Whether `name` has a secret name's form (see [`SecretName`]).
fn well_formed(name: &str) -> bool {
    let allowed = |c: char| matches!(c, 'a'..='z' | '0'..='9' | '.' | '_' | '-');
    let starts_well = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    starts_well && name.len() <= MAX_NAME_LEN && name.chars().all(allowed)
}

impl FromStr for SecretName {
    type Err = SecretError;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        if !well_formed(name) {
            Err(SecretError::InvalidName(name.to_string()))
        } else if crate::reserved_secret(name) {
            Err(SecretError::Reserved(name.to_string()))
        } else {
            Ok(SecretName(name.to_string()))
        }
    }
}

impl<'de> serde::Deserialize<'de> for SecretName {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

impl serde::Serialize for SecretName {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl fmt::Display for SecretName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error(
        "invalid secret name {0:?}: use 1-64 lowercase letters, digits, '.', '_' or '-', starting with a letter or digit"
    )]
    InvalidName(String),
    #[error(
        "{0} is one of Imperium's own secrets (imperium.… and api.openai-token): no setting, \
         connector or command may name, store or delete it"
    )]
    Reserved(String),
    #[error("a secret value cannot be empty")]
    EmptyValue,
    /// The OS keychain takes no new entry: on Windows, Credential Manager reached the most it holds
    /// for the user (error 8, which it words as a lack of memory).
    #[error(
        "the system's credential store is full; remove credentials you no longer need from it (on Windows: Control Panel, Credential Manager)"
    )]
    Full,
    #[error("keychain error: {0}")]
    Keychain(#[from] keyring::Error),
    #[error("encrypted secret file: {0}")]
    File(String),
    /// A write to the read-only directory store ([`crate::DirectorySecrets`]): the secret is a
    /// Docker secret, which the daemon never writes. The text names the secret and never a value.
    #[error(
        "secrets on this server are Docker secrets: add the file `{0}` to the stack's secrets and restart"
    )]
    ReadOnly(String),
    /// The directory store cannot give this secret: it is not a plain file, is too large, or
    /// cannot be read. The text names the secret and the reason, never the content.
    #[error("the secret file `{name}` cannot be used: {reason}")]
    Unusable { name: String, reason: String },
}

impl SecretError {
    /// Whether this means the OS has no usable keychain (no Secret Service on headless Linux,
    /// a locked, unreachable or full store) rather than a problem with one secret.
    pub fn is_keychain_unavailable(&self) -> bool {
        matches!(
            self,
            SecretError::Full
                | SecretError::Keychain(
                    keyring::Error::PlatformFailure(_) | keyring::Error::NoStorageAccess(_)
                )
        )
    }

    /// The error of a keychain write: a full store is told from every other failure.
    fn of_write(error: keyring::Error) -> SecretError {
        if store_is_full(&error) {
            SecretError::Full
        } else {
            error.into()
        }
    }
}

/// Whether a keychain write failed because Windows Credential Manager holds all it can:
/// `ERROR_NOT_ENOUGH_MEMORY`, which it gives for the user's whole store and not for one large value
/// (that is refused before, as too long).
#[cfg(windows)]
fn store_is_full(error: &keyring::Error) -> bool {
    const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
    matches!(
        error,
        keyring::Error::PlatformFailure(source)
            if source
                .downcast_ref::<keyring::windows::Error>()
                .is_some_and(|code| code.0 == ERROR_NOT_ENOUGH_MEMORY)
    )
}

#[cfg(not(windows))]
fn store_is_full(_: &keyring::Error) -> bool {
    false
}

/// Stores or replaces a secret in the OS keychain. Imperium Cloud's names are refused
/// ([`crate::cloud_secret`]): only [`CloudSecrets`] reaches them.
pub fn store_secret(name: &SecretName, value: &str) -> Result<(), SecretError> {
    refuse_cloud(name)?;
    store_secret_raw(name, value)
}

fn store_secret_raw(name: &SecretName, value: &str) -> Result<(), SecretError> {
    if value.is_empty() {
        return Err(SecretError::EmptyValue);
    }
    keyring::Entry::new(KEYCHAIN_SERVICE, name.as_str())?
        .set_password(value)
        .map_err(SecretError::of_write)
}

/// Reads a secret. Returns `None` when no secret has that name. Imperium Cloud's names are
/// refused, as for [`store_secret`].
pub fn load_secret(name: &SecretName) -> Result<Option<String>, SecretError> {
    refuse_cloud(name)?;
    load_secret_raw(name)
}

fn load_secret_raw(name: &SecretName) -> Result<Option<String>, SecretError> {
    match keyring::Entry::new(KEYCHAIN_SERVICE, name.as_str())?.get_password() {
        Ok(value) => Ok(Some(value)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Removes a secret. Returns whether one existed. Imperium Cloud's names are refused, as for
/// [`store_secret`].
pub fn delete_secret(name: &SecretName) -> Result<bool, SecretError> {
    refuse_cloud(name)?;
    delete_secret_raw(name)
}

fn delete_secret_raw(name: &SecretName) -> Result<bool, SecretError> {
    match keyring::Entry::new(KEYCHAIN_SERVICE, name.as_str())?.delete_credential() {
        Ok(()) => Ok(true),
        Err(keyring::Error::NoEntry) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// The seal on [`SecretStore`]: only this crate's stores implement it, so no other type can
/// hold a store's `*_raw` methods.
mod sealed {
    pub trait Sealed {}
}
pub(crate) use sealed::Sealed;

/// Proof that the caller is this crate, which the `*_raw` methods of [`SecretStore`] ask for: only
/// [`CloudSecrets`] (and the stores themselves, when they move or probe secrets) make one, so no
/// other code can reach Imperium Cloud's key through a store's guard.
#[derive(Debug)]
pub struct Unguarded(());

impl Unguarded {
    pub(crate) fn new() -> Self {
        Unguarded(())
    }
}

/// Where secrets are kept. The daemon holds one `Arc<dyn SecretStore>` and hands it to every
/// part that needs a key, so the backing store can be swapped (the OS keychain normally, memory
/// in tests or headless runs).
///
/// `load`, `store` and `delete` refuse Imperium Cloud's names (`imperium.cloud` and
/// `imperium.cloud.…`, [`crate::cloud_secret`]) with [`SecretError::Reserved`], so a setting, an
/// MCP server or a command that reached the store cannot read, replace or remove the key. Only
/// [`CloudSecrets`] can, through the `*_raw` methods.
pub trait SecretStore: sealed::Sealed + Send + Sync + fmt::Debug {
    /// Reads a secret without the cloud-name guard; for [`CloudSecrets`] and the stores.
    fn load_raw(&self, name: &SecretName, guard: &Unguarded)
    -> Result<Option<String>, SecretError>;
    /// Stores a secret without the cloud-name guard.
    fn store_raw(
        &self,
        name: &SecretName,
        value: &str,
        guard: &Unguarded,
    ) -> Result<(), SecretError>;
    /// Removes a secret without the cloud-name guard.
    fn delete_raw(&self, name: &SecretName, guard: &Unguarded) -> Result<bool, SecretError>;

    /// Whether the store refuses every write ([`crate::DirectorySecrets`]): the daemon then
    /// answers a secret write with `-32010` and starts nothing that would need to mint a secret.
    fn read_only(&self) -> bool {
        false
    }

    /// Whether the store keeps its secrets as files under `folder`, so that a copy of that
    /// folder carries them along.
    fn kept_inside(&self, _folder: &std::path::Path) -> bool {
        false
    }

    /// The names of every secret the store holds, Imperium's own included, or `None` when it
    /// cannot list them (an OS keychain). Names only: a value still needs a load.
    fn stored_names(&self) -> Result<Option<Vec<SecretName>>, SecretError> {
        Ok(None)
    }

    /// Reads a secret. Returns `None` when no secret has that name.
    fn load(&self, name: &SecretName) -> Result<Option<String>, SecretError> {
        refuse_cloud(name)?;
        self.load_raw(name, &Unguarded::new())
    }
    /// Stores or replaces a secret; an empty value is refused.
    fn store(&self, name: &SecretName, value: &str) -> Result<(), SecretError> {
        refuse_cloud(name)?;
        self.store_raw(name, value, &Unguarded::new())
    }
    /// Removes a secret. Returns whether one existed.
    fn delete(&self, name: &SecretName) -> Result<bool, SecretError> {
        refuse_cloud(name)?;
        self.delete_raw(name, &Unguarded::new())
    }
}

fn refuse_cloud(name: &SecretName) -> Result<(), SecretError> {
    if crate::cloud_secret(name.as_str()) {
        Err(SecretError::Reserved(name.to_string()))
    } else {
        Ok(())
    }
}

/// The handle of the `cloud` module to Imperium Cloud's own secrets: the device key
/// (`imperium.cloud`) and the key that signs the local caps (`imperium.cloud.limits_key`). It is
/// the only way to load, store or delete them; [`SecretStore`] itself refuses those names.
#[derive(Debug, Clone)]
pub struct CloudSecrets {
    store: std::sync::Arc<dyn SecretStore>,
}

/// One of Imperium Cloud's secrets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudSecret {
    /// The device key, `imperium.cloud`.
    Key,
    /// The key that signs `limits.json`, `imperium.cloud.limits_key`.
    LimitsKey,
    /// A device key signed out while the gateway could not be reached, kept only until its
    /// queued revocation goes through, `imperium.cloud.revoke_pending`. It is never sent anywhere
    /// but the revoke route.
    PendingRevocation,
}

impl CloudSecret {
    /// The secret's name in the store.
    pub fn name(self) -> SecretName {
        SecretName::internal(match self {
            CloudSecret::Key => crate::CLOUD_KEY_SECRET,
            CloudSecret::LimitsKey => "imperium.cloud.limits_key",
            CloudSecret::PendingRevocation => "imperium.cloud.revoke_pending",
        })
    }
}

impl CloudSecrets {
    pub fn new(store: std::sync::Arc<dyn SecretStore>) -> Self {
        CloudSecrets { store }
    }

    /// Reads the secret; `None` when none is stored.
    pub fn load(&self, secret: CloudSecret) -> Result<Option<String>, SecretError> {
        self.store.load_raw(&secret.name(), &Unguarded::new())
    }

    /// Stores or replaces the secret.
    pub fn store(&self, secret: CloudSecret, value: &str) -> Result<(), SecretError> {
        self.store
            .store_raw(&secret.name(), value, &Unguarded::new())
    }

    /// Removes the secret; whether one existed.
    pub fn delete(&self, secret: CloudSecret) -> Result<bool, SecretError> {
        self.store.delete_raw(&secret.name(), &Unguarded::new())
    }
}

/// Secrets in the OS keychain: [`load_secret`], [`store_secret`], and [`delete_secret`].
#[derive(Debug, Clone, Copy, Default)]
pub struct KeychainSecrets;

impl Sealed for KeychainSecrets {}

impl SecretStore for KeychainSecrets {
    fn load_raw(&self, name: &SecretName, _: &Unguarded) -> Result<Option<String>, SecretError> {
        load_secret_raw(name)
    }

    fn store_raw(&self, name: &SecretName, value: &str, _: &Unguarded) -> Result<(), SecretError> {
        store_secret_raw(name, value)
    }

    fn delete_raw(&self, name: &SecretName, _: &Unguarded) -> Result<bool, SecretError> {
        delete_secret_raw(name)
    }
}

/// A store that fails every call as a keychain with no Secret Service does (headless Linux),
/// for tests of what must keep working without one.
#[derive(Debug, Default)]
pub struct UnavailableSecrets;

impl UnavailableSecrets {
    fn error() -> SecretError {
        SecretError::Keychain(keyring::Error::NoStorageAccess(Box::new(
            std::io::Error::other("no Secret Service"),
        )))
    }
}

impl Sealed for UnavailableSecrets {}

impl SecretStore for UnavailableSecrets {
    fn load_raw(&self, _: &SecretName, _: &Unguarded) -> Result<Option<String>, SecretError> {
        Err(Self::error())
    }

    fn store_raw(&self, _: &SecretName, _: &str, _: &Unguarded) -> Result<(), SecretError> {
        Err(Self::error())
    }

    fn delete_raw(&self, _: &SecretName, _: &Unguarded) -> Result<bool, SecretError> {
        Err(Self::error())
    }
}

/// Secrets held in memory for the life of the process, for tests and headless runs.
#[derive(Default)]
pub struct MemorySecrets {
    values: Mutex<HashMap<SecretName, String>>,
}

impl MemorySecrets {
    pub fn new() -> Self {
        MemorySecrets::default()
    }

    /// The names of the secrets held, sorted.
    pub(crate) fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.values().keys().map(ToString::to_string).collect();
        names.sort();
        names
    }

    fn values(&self) -> std::sync::MutexGuard<'_, HashMap<SecretName, String>> {
        // The map is only read or replaced whole-entry, so a poisoned lock holds valid data.
        self.values
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl fmt::Debug for MemorySecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemorySecrets")
            .field("names", &self.names())
            .finish_non_exhaustive()
    }
}

impl Sealed for MemorySecrets {}

impl SecretStore for MemorySecrets {
    fn load_raw(&self, name: &SecretName, _: &Unguarded) -> Result<Option<String>, SecretError> {
        Ok(self.values().get(name).cloned())
    }

    fn store_raw(&self, name: &SecretName, value: &str, _: &Unguarded) -> Result<(), SecretError> {
        if value.is_empty() {
            return Err(SecretError::EmptyValue);
        }
        self.values().insert(name.clone(), value.to_string());
        Ok(())
    }

    fn delete_raw(&self, name: &SecretName, _: &Unguarded) -> Result<bool, SecretError> {
        Ok(self.values().remove(name).is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_names_parse() {
        for name in ["openrouter", "hf.token", "my_key-2", "0day"] {
            assert_eq!(name.parse::<SecretName>().unwrap().as_str(), name);
        }
    }

    #[test]
    fn invalid_names_are_rejected() {
        let too_long = "a".repeat(MAX_NAME_LEN + 1);
        for name in [
            "",
            "OpenRouter",
            "-lead",
            "has space",
            "slash/name",
            &too_long,
        ] {
            assert!(
                matches!(name.parse::<SecretName>(), Err(SecretError::InvalidName(_))),
                "{name:?} should be invalid"
            );
        }
    }

    /// Imperium's own secrets cannot be named from outside (the `imperium secret` command, a
    /// configuration reference, a protocol param all parse), only by Imperium's own code.
    #[test]
    fn internal_names_are_refused_when_parsed() {
        for name in [
            "imperium.cloud",
            "imperium.keychain-probe",
            "api.openai-token",
        ] {
            assert!(
                matches!(name.parse::<SecretName>(), Err(SecretError::Reserved(_))),
                "{name}"
            );
            assert_eq!(SecretName::internal(name).as_str(), name);
            assert_eq!(SecretName::stored(name).unwrap().as_str(), name);
        }
        assert!("imperiums".parse::<SecretName>().is_ok());
        assert!(SecretName::stored("Bad Name").is_none());
        let store = MemorySecrets::new();
        let own = SecretName::internal("imperium.ratio.key.a");
        store.store(&own, "k").unwrap();
        assert_eq!(store.load(&own).unwrap().as_deref(), Some("k"));
    }

    /// The reserved `imperium.cloud` namespace at the store boundary: the
    /// general store API refuses to read, write or delete any of its names, whichever store backs
    /// it, while `CloudSecrets` can.
    #[test]
    fn the_general_store_refuses_the_cloud_names_and_cloud_secrets_can_use_them() {
        use std::sync::Arc;

        let dir = tempfile::tempdir().unwrap();
        let stores: Vec<(&str, Arc<dyn SecretStore>)> = vec![
            ("memory", Arc::new(MemorySecrets::new())),
            (
                "file",
                Arc::new(crate::FileSecrets::new(
                    dir.path().join("secrets.enc"),
                    crate::KeySource::KeyFile(dir.path().join("secrets.key")),
                )),
            ),
        ];
        for (label, store) in stores {
            for secret in [
                CloudSecret::Key,
                CloudSecret::LimitsKey,
                CloudSecret::PendingRevocation,
            ] {
                let name = secret.name();
                assert!(
                    matches!(store.load(&name), Err(SecretError::Reserved(_))),
                    "{label} load {name}"
                );
                assert!(
                    matches!(store.store(&name, "v"), Err(SecretError::Reserved(_))),
                    "{label} store {name}"
                );
                assert!(
                    matches!(store.delete(&name), Err(SecretError::Reserved(_))),
                    "{label} delete {name}"
                );
            }
            // A name below `imperium.cloud.` is cloud's too.
            let nested = SecretName::internal("imperium.cloud.anything");
            assert!(store.load(&nested).is_err(), "{label}");
            // Other internal names (a Ratio session key) are not cloud's.
            let ratio = SecretName::internal("imperium.ratio.key.s1");
            store.store(&ratio, "r").unwrap();
            assert_eq!(store.load(&ratio).unwrap().as_deref(), Some("r"), "{label}");

            let cloud = CloudSecrets::new(Arc::clone(&store));
            assert_eq!(cloud.load(CloudSecret::Key).unwrap(), None, "{label}");
            cloud.store(CloudSecret::Key, "imk_test_x").unwrap();
            cloud.store(CloudSecret::LimitsKey, "limits").unwrap();
            assert_eq!(
                cloud.load(CloudSecret::Key).unwrap().as_deref(),
                Some("imk_test_x"),
                "{label}"
            );
            // Still refused to everyone else, even with the secret present.
            assert!(store.load(&CloudSecret::Key.name()).is_err(), "{label}");
            assert!(cloud.delete(CloudSecret::Key).unwrap(), "{label}");
            assert!(!cloud.delete(CloudSecret::Key).unwrap(), "{label}");
        }
    }

    #[test]
    #[should_panic(expected = "not one of Imperium's own")]
    fn internal_takes_only_reserved_names() {
        let _ = SecretName::internal("openrouter");
    }

    /// The public keychain functions refuse the cloud names too (before touching the keychain).
    #[test]
    fn the_free_keychain_functions_refuse_the_cloud_names() {
        for secret in [CloudSecret::Key, CloudSecret::LimitsKey] {
            let name = secret.name();
            assert!(matches!(load_secret(&name), Err(SecretError::Reserved(_))));
            assert!(matches!(
                store_secret(&name, "v"),
                Err(SecretError::Reserved(_))
            ));
            assert!(matches!(
                delete_secret(&name),
                Err(SecretError::Reserved(_))
            ));
        }
    }

    /// Windows words a full Credential Manager as a lack of memory (error 8).
    #[cfg(windows)]
    #[test]
    fn windows_error_8_is_a_full_store_and_others_are_not() {
        let failure = |code| {
            SecretError::of_write(keyring::Error::PlatformFailure(Box::new(
                keyring::windows::Error(code),
            )))
        };
        assert!(matches!(failure(8), SecretError::Full));
        assert!(failure(8).is_keychain_unavailable());
        assert!(matches!(failure(5), SecretError::Keychain(_)));
    }

    #[test]
    fn empty_values_are_rejected_before_touching_the_keychain() {
        let name: SecretName = "unused".parse().unwrap();
        assert!(matches!(
            store_secret(&name, ""),
            Err(SecretError::EmptyValue)
        ));
        assert!(matches!(
            KeychainSecrets.store(&name, ""),
            Err(SecretError::EmptyValue)
        ));
    }

    #[test]
    fn memory_secrets_store_load_and_delete() {
        let store = MemorySecrets::new();
        let name: SecretName = "openrouter".parse().unwrap();
        assert_eq!(store.load(&name).unwrap(), None);
        assert!(matches!(
            store.store(&name, ""),
            Err(SecretError::EmptyValue)
        ));
        store.store(&name, "sk-1").unwrap();
        store.store(&name, "sk-2").unwrap();
        assert_eq!(store.load(&name).unwrap().as_deref(), Some("sk-2"));
        let debug = format!("{store:?}");
        assert!(
            debug.contains("openrouter") && !debug.contains("sk-2"),
            "{debug}"
        );
        assert!(store.delete(&name).unwrap());
        assert!(!store.delete(&name).unwrap());
        assert_eq!(store.load(&name).unwrap(), None);
    }
}
