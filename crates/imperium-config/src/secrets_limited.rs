//! A [`SecretStore`] with the limits of Windows Credential Manager, for tests.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::secrets::{MemorySecrets, Sealed, SecretError, SecretName, SecretStore, Unguarded};

/// The most bytes of one credential's value on Windows (`CRED_MAX_CREDENTIAL_BLOB_SIZE`), where
/// the keychain keeps text as UTF-16.
const MAX_BLOB_BYTES: usize = 2560;

/// Secrets in memory with the limits of Windows Credential Manager, for tests: a value has at most
/// 2560 bytes of UTF-16, and once the store holds its number of entries a new one is refused as
/// [`SecretError::Full`] while an existing one can still be replaced. Windows does not document
/// its own total, which is in bytes; a number of entries stands in for it here.
#[derive(Debug)]
pub struct LimitedSecrets {
    inner: MemorySecrets,
    max_entries: usize,
    delay: Duration,
    calls: AtomicUsize,
    /// Held over the count and the write that follows it.
    writing: Mutex<()>,
}

impl LimitedSecrets {
    pub fn new(max_entries: usize) -> Self {
        LimitedSecrets {
            inner: MemorySecrets::new(),
            max_entries,
            delay: Duration::ZERO,
            calls: AtomicUsize::new(0),
            writing: Mutex::new(()),
        }
    }

    /// The store with every call taking `delay`, as a keychain behind a slow service does.
    #[must_use]
    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// How many calls (loads, stores and deletes) the store was asked for.
    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn called(&self) {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
    }

    /// The names of the entries, sorted. A keychain cannot be listed through [`SecretStore`], so
    /// neither can this store there.
    pub fn names(&self) -> Vec<String> {
        self.inner.names()
    }
}

impl Sealed for LimitedSecrets {}

impl SecretStore for LimitedSecrets {
    fn kept_inside(&self, folder: &std::path::Path) -> bool {
        self.inner.kept_inside(folder)
    }

    fn load_raw(
        &self,
        name: &SecretName,
        guard: &Unguarded,
    ) -> Result<Option<String>, SecretError> {
        self.called();
        self.inner.load_raw(name, guard)
    }

    fn store_raw(
        &self,
        name: &SecretName,
        value: &str,
        guard: &Unguarded,
    ) -> Result<(), SecretError> {
        self.called();
        let _writing = self
            .writing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if value.encode_utf16().count() * 2 > MAX_BLOB_BYTES {
            return Err(SecretError::Keychain(keyring::Error::TooLong(
                "password".into(),
                2560,
            )));
        }
        let names = self.inner.names();
        if names.len() >= self.max_entries && !names.iter().any(|held| held == name.as_str()) {
            return Err(SecretError::Full);
        }
        self.inner.store_raw(name, value, guard)
    }

    fn delete_raw(&self, name: &SecretName, guard: &Unguarded) -> Result<bool, SecretError> {
        self.called();
        self.inner.delete_raw(name, guard)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_store_refuses_new_entries_only_and_long_values_always() {
        let store = LimitedSecrets::new(1);
        let (one, two): (SecretName, SecretName) = ("one".parse().unwrap(), "two".parse().unwrap());
        store.store(&one, "a").unwrap();
        store.store(&one, "b").unwrap();
        let full = store.store(&two, "a").unwrap_err();
        assert!(matches!(full, SecretError::Full));
        assert!(full.is_keychain_unavailable());
        assert!(store.store(&one, &"x".repeat(1280)).is_ok());
        assert!(matches!(
            store.store(&one, &"x".repeat(1281)),
            Err(SecretError::Keychain(keyring::Error::TooLong(..)))
        ));
        store.delete(&one).unwrap();
        store.store(&two, "a").unwrap();
        assert_eq!(store.names(), ["two"]);
    }
}
