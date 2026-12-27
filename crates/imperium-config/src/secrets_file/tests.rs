#![cfg_attr(not(unix), allow(unused_imports))]
use super::auto::{
    AutoSecrets, KEYCHAIN_PROBE, MigrationReport, Opener, SecretBackend, choose_backend,
    detect_backend, read_backend_record, write_backend_record,
};
use super::envelope::KEY_LEN;
use super::private_file::{MAX_PRIVATE_FILE_LEN, read_private_file};
use super::rekey::RekeyStep;
use super::{FileSecrets, KeySource, PASSPHRASE_FILE_ENV};
use crate::paths::Paths;
use crate::secrets::SecretError;
use crate::secrets::SecretName;
use crate::secrets::SecretStore;
use crate::secrets::Unguarded;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use zeroize::Zeroizing;

use crate::secrets::MemorySecrets;
use std::sync::atomic::{AtomicBool, Ordering};

fn name(text: &str) -> SecretName {
    text.parse().unwrap()
}

fn key_file_store(dir: &Path) -> FileSecrets {
    FileSecrets::new(
        dir.join("secrets.enc"),
        KeySource::KeyFile(dir.join("secrets.key")),
    )
}

fn passphrase_store(dir: &Path, passphrase: &str) -> FileSecrets {
    FileSecrets::new(
        dir.join("secrets.enc"),
        KeySource::Passphrase(Arc::new(Zeroizing::new(passphrase.to_string()))),
    )
    .with_test_cost()
}

fn unavailable() -> SecretError {
    SecretError::Keychain(keyring::Error::NoStorageAccess(Box::new(
        std::io::Error::other("no Secret Service"),
    )))
}

/// A keychain that fails every call until switched on.
#[derive(Debug, Default)]
struct FakeKeychain {
    on: AtomicBool,
    inner: MemorySecrets,
}

impl FakeKeychain {
    fn check(&self) -> Result<(), SecretError> {
        if self.on.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(unavailable())
        }
    }
}

#[derive(Debug, Clone)]
struct SharedKeychain(Arc<FakeKeychain>);

impl crate::secrets::Sealed for SharedKeychain {}

impl SecretStore for SharedKeychain {
    fn load_raw(
        &self,
        name: &SecretName,
        guard: &Unguarded,
    ) -> Result<Option<String>, SecretError> {
        self.0.check()?;
        self.0.inner.load_raw(name, guard)
    }
    fn store_raw(
        &self,
        name: &SecretName,
        value: &str,
        guard: &Unguarded,
    ) -> Result<(), SecretError> {
        self.0.check()?;
        self.0.inner.store_raw(name, value, guard)
    }
    fn delete_raw(&self, name: &SecretName, guard: &Unguarded) -> Result<bool, SecretError> {
        self.0.check()?;
        self.0.inner.delete_raw(name, guard)
    }
}

/// Opens a store over the fake keychain with the backend pinned, as a daemon start would.
fn open(dir: &Path, keychain: &Arc<FakeKeychain>, backend: SecretBackend) -> AutoSecrets {
    AutoSecrets::with_parts(
        Arc::new(SharedKeychain(keychain.clone())),
        key_file_store(dir),
        backend,
    )
}

#[test]
fn a_key_file_store_round_trips_and_never_holds_plaintext() {
    let dir = tempfile::tempdir().unwrap();
    let store = key_file_store(dir.path());
    assert_eq!(store.load(&name("openrouter")).unwrap(), None);
    store.store(&name("openrouter"), "sk-very-secret").unwrap();
    store.store(&name("hf.token"), "hf_other").unwrap();
    assert_eq!(
        store.load(&name("openrouter")).unwrap().as_deref(),
        Some("sk-very-secret")
    );
    let on_disk = fs::read_to_string(dir.path().join("secrets.enc")).unwrap();
    for leaked in ["sk-very-secret", "hf_other", "openrouter", "hf.token"] {
        assert!(
            !on_disk.contains(leaked),
            "{leaked} is on disk in the clear"
        );
    }
    // A new instance (another process) reads the same secrets.
    let again = key_file_store(dir.path());
    assert_eq!(
        again.load(&name("hf.token")).unwrap().as_deref(),
        Some("hf_other")
    );
    assert!(again.delete(&name("hf.token")).unwrap());
    assert!(!again.delete(&name("hf.token")).unwrap());
    assert_eq!(again.names().unwrap(), vec![name("openrouter")]);
    assert!(matches!(
        again.store(&name("x"), ""),
        Err(SecretError::EmptyValue)
    ));
    // No temporary file is left behind.
    let leftovers: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|file| file.ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[cfg(unix)]
#[test]
fn the_key_secret_and_lock_files_are_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    key_file_store(&data).store(&name("a"), "value").unwrap();
    for file in ["secrets.key", "secrets.enc", "secrets.lock"] {
        let mode = fs::metadata(data.join(file)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{file}");
    }
    let mode = fs::metadata(&data).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700, "a data folder made for the secrets");
    fs::set_permissions(data.join("secrets.key"), fs::Permissions::from_mode(0o644)).unwrap();
    let error = key_file_store(&data)
        .load(&name("a"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("chmod 600"), "{error}");
}

#[cfg(unix)]
#[test]
fn a_symlinked_key_file_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let store = key_file_store(dir.path());
    store.store(&name("a"), "value").unwrap();
    let real = dir.path().join("real.key");
    fs::rename(dir.path().join("secrets.key"), &real).unwrap();
    std::os::unix::fs::symlink(&real, dir.path().join("secrets.key")).unwrap();
    let error = store.load(&name("a")).unwrap_err().to_string();
    assert!(error.contains("symbolic link"), "{error}");
}

#[test]
fn a_missing_key_file_is_an_error_not_a_fresh_key() {
    let dir = tempfile::tempdir().unwrap();
    key_file_store(dir.path())
        .store(&name("a"), "value")
        .unwrap();
    fs::remove_file(dir.path().join("secrets.key")).unwrap();
    let store = key_file_store(dir.path());
    let error = store.load(&name("a")).unwrap_err().to_string();
    assert!(error.contains("missing"), "{error}");
    // Writing must not replace the key and so orphan the secrets.
    assert!(store.store(&name("b"), "v").is_err());
    assert!(!dir.path().join("secrets.key").exists());
}

#[test]
fn a_passphrase_opens_the_file_and_a_wrong_one_does_not() {
    let dir = tempfile::tempdir().unwrap();
    passphrase_store(dir.path(), "correct horse")
        .store(&name("a"), "value")
        .unwrap();
    let on_disk = fs::read_to_string(dir.path().join("secrets.enc")).unwrap();
    assert!(on_disk.contains("argon2id") && !on_disk.contains("value"));
    assert!(!dir.path().join("secrets.key").exists());
    assert_eq!(
        passphrase_store(dir.path(), "correct horse")
            .load(&name("a"))
            .unwrap()
            .as_deref(),
        Some("value")
    );
    let error = passphrase_store(dir.path(), "wrong")
        .load(&name("a"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("wrong passphrase"), "{error}");
    // Several writes in a row reuse the derived key.
    let store = passphrase_store(dir.path(), "correct horse");
    store.store(&name("b"), "two").unwrap();
    store.store(&name("c"), "three").unwrap();
    assert_eq!(store.names().unwrap().len(), 3);
}

#[test]
fn the_passphrase_comes_from_a_file_never_the_environment() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::under(dir.path());
    let phrase = dir.path().join("phrase");
    fs::write(&phrase, "correct horse\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&phrase, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let store = FileSecrets::for_paths_with(&paths, Some(&phrase)).unwrap();
    assert!(matches!(store.source, KeySource::Passphrase(_)));
    let default = FileSecrets::for_paths_with(&paths, None).unwrap();
    assert!(matches!(default.source, KeySource::KeyFile(_)));
    // The passphrase itself is never in the debug output.
    assert!(!format!("{store:?}").contains("correct horse"));
    fs::write(&phrase, "\n").unwrap();
    assert!(FileSecrets::for_paths_with(&paths, Some(&phrase)).is_err());
    assert!(FileSecrets::for_paths_with(&paths, Some(&dir.path().join("none"))).is_err());
}

#[test]
fn the_wrong_kind_of_key_is_explained() {
    let dir = tempfile::tempdir().unwrap();
    passphrase_store(dir.path(), "pw")
        .store(&name("a"), "v")
        .unwrap();
    let error = key_file_store(dir.path())
        .load(&name("a"))
        .unwrap_err()
        .to_string();
    assert!(error.contains(PASSPHRASE_FILE_ENV), "{error}");
    let other = tempfile::tempdir().unwrap();
    key_file_store(other.path()).store(&name("a"), "v").unwrap();
    let error = passphrase_store(other.path(), "pw")
        .load(&name("a"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("key file"), "{error}");
}

#[test]
fn a_tampered_file_fails_to_decrypt() {
    let dir = tempfile::tempdir().unwrap();
    let store = key_file_store(dir.path());
    store.store(&name("a"), "value").unwrap();
    let path = dir.path().join("secrets.enc");
    let original = fs::read_to_string(&path).unwrap();

    let mut envelope: serde_json::Value = serde_json::from_str(&original).unwrap();
    let mut bytes = BASE64
        .decode(envelope["ciphertext"].as_str().unwrap())
        .unwrap();
    bytes[0] ^= 1;
    envelope["ciphertext"] = BASE64.encode(bytes).into();
    fs::write(&path, envelope.to_string()).unwrap();
    let error = store.load(&name("a")).unwrap_err().to_string();
    assert!(error.contains("modified"), "{error}");

    // The header is authenticated too: a different version is refused.
    let mut envelope: serde_json::Value = serde_json::from_str(&original).unwrap();
    envelope["version"] = 2.into();
    fs::write(&path, envelope.to_string()).unwrap();
    assert!(store.load(&name("a")).is_err());
}

#[test]
fn a_hostile_key_derivation_cost_is_refused_before_deriving() {
    let dir = tempfile::tempdir().unwrap();
    let store = passphrase_store(dir.path(), "pw");
    store.store(&name("a"), "v").unwrap();
    let path = dir.path().join("secrets.enc");
    let original: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    for (field, value) in [
        ("memory_kib", 4_294_967_295u64),
        ("memory_kib", 1024),
        ("iterations", 1000),
        ("iterations", 0),
        ("lanes", 100),
    ] {
        let mut envelope = original.clone();
        envelope["kdf"][field] = value.into();
        fs::write(&path, envelope.to_string()).unwrap();
        // A fresh store has no cached key, so this would otherwise derive.
        let started = std::time::Instant::now();
        let error = passphrase_store(dir.path(), "pw")
            .load(&name("a"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("allowed range"), "{field}={value}: {error}");
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }
}

#[test]
fn a_key_file_header_with_extra_fields_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let store = key_file_store(dir.path());
    store.store(&name("a"), "v").unwrap();
    let path = dir.path().join("secrets.enc");
    let mut envelope: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    envelope["kdf"]["salt"] = "AAAAAAAAAAAAAAAAAAAAAA==".into();
    fs::write(&path, envelope.to_string()).unwrap();
    let error = store.load(&name("a")).unwrap_err().to_string();
    assert!(error.contains("extra fields"), "{error}");
    // So are extra fields on the file itself.
    let mut envelope: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    envelope["kdf"].as_object_mut().unwrap().remove("salt");
    envelope["surprise"] = 1.into();
    fs::write(&path, envelope.to_string()).unwrap();
    assert!(store.load(&name("a")).is_err());
    // A passphrase header missing its salt is rejected too.
    let other = tempfile::tempdir().unwrap();
    let pass = passphrase_store(other.path(), "pw");
    pass.store(&name("a"), "v").unwrap();
    let path = other.path().join("secrets.enc");
    let mut envelope: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    envelope["kdf"].as_object_mut().unwrap().remove("salt");
    fs::write(&path, envelope.to_string()).unwrap();
    assert!(
        passphrase_store(other.path(), "pw")
            .load(&name("a"))
            .is_err()
    );
}

#[test]
fn each_write_uses_a_fresh_nonce() {
    let dir = tempfile::tempdir().unwrap();
    let store = key_file_store(dir.path());
    let path = dir.path().join("secrets.enc");
    store.store(&name("a"), "value").unwrap();
    let first = fs::read_to_string(&path).unwrap();
    store.store(&name("a"), "value").unwrap();
    let second = fs::read_to_string(&path).unwrap();
    assert_ne!(first, second);
}

#[test]
fn the_backend_is_decided_once_and_only_on_linux() {
    let keychain = SharedKeychain(Arc::new(FakeKeychain::default()));
    let expected = if cfg!(target_os = "linux") {
        SecretBackend::EncryptedFile
    } else {
        SecretBackend::Keychain
    };
    assert_eq!(detect_backend(&keychain), expected);
    keychain.0.on.store(true, Ordering::SeqCst);
    assert_eq!(detect_backend(&keychain), SecretBackend::Keychain);
}

/// The probe and the API token are Imperium's own names, which no user-facing parse
/// accepts: the probe still reads through the store, and a file holding the token still
/// lists it and moves it to the keychain.
#[test]
fn imperiums_own_secrets_still_work_inside_the_stores() {
    assert!(KEYCHAIN_PROBE.parse::<SecretName>().is_err());
    assert_eq!(
        detect_backend(&MemorySecrets::new()),
        SecretBackend::Keychain
    );
    let dir = tempfile::tempdir().unwrap();
    let file = key_file_store(dir.path());
    let token = SecretName::internal("api.openai-token");
    file.store(&token, "sk-own").unwrap();
    file.store(&name("a"), "value").unwrap();
    let mut names = file.names().unwrap();
    names.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    assert_eq!(names, [name("a"), token.clone()]);
    let keychain = MemorySecrets::new();
    assert_eq!(file.drain_into(&keychain).unwrap(), 2);
    assert_eq!(keychain.load(&token).unwrap().as_deref(), Some("sk-own"));
}

#[test]
fn a_file_backed_store_works_without_touching_the_keychain() {
    let dir = tempfile::tempdir().unwrap();
    let keychain = Arc::new(FakeKeychain::default());
    let auto = open(dir.path(), &keychain, SecretBackend::EncryptedFile);
    auto.store(&name("a"), "value").unwrap();
    assert_eq!(auto.load(&name("a")).unwrap().as_deref(), Some("value"));
    assert!(auto.fallback_warning().contains("weaker than a keychain"));
    assert!(auto.delete(&name("a")).unwrap());
    assert!(!auto.delete(&name("a")).unwrap());
    assert_eq!(auto.load(&name("a")).unwrap(), None);
    assert_eq!(auto.migrate().unwrap(), MigrationReport::default());
}

#[test]
fn a_failing_keychain_is_an_error_and_never_a_reason_to_write_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let keychain = Arc::new(FakeKeychain::default());
    let auto = open(dir.path(), &keychain, SecretBackend::Keychain);
    // The keychain fails (locked, say) after the backend was decided.
    assert!(auto.store(&name("a"), "value").is_err());
    assert!(auto.load(&name("a")).is_err());
    assert!(!dir.path().join("secrets.enc").exists());
    assert!(!dir.path().join("secrets.key").exists());
    // A delete during the error reports it rather than "not stored".
    assert!(auto.delete(&name("a")).is_err());
}

#[test]
fn secrets_move_into_a_keychain_found_at_a_later_start() {
    let dir = tempfile::tempdir().unwrap();
    let keychain = Arc::new(FakeKeychain::default());
    let before = open(dir.path(), &keychain, SecretBackend::EncryptedFile);
    before.store(&name("a"), "one").unwrap();
    before.store(&name("b"), "two").unwrap();
    before.store(&name("c"), "three").unwrap();
    assert!(before.file.exists());

    keychain.on.store(true, Ordering::SeqCst);
    // Still file-backed until the next start: nothing moves behind its back.
    assert_eq!(before.load(&name("a")).unwrap().as_deref(), Some("one"));
    assert_eq!(keychain.inner.load(&name("a")).unwrap(), None);

    let after = open(dir.path(), &keychain, SecretBackend::Keychain);
    // Reading before the move finds the file's copy and moves nothing.
    assert_eq!(after.load(&name("a")).unwrap().as_deref(), Some("one"));
    assert_eq!(keychain.inner.load(&name("a")).unwrap(), None);
    assert!(after.file.exists());
    // The daemon's migration moves them all.
    assert_eq!(after.migrate().unwrap(), MigrationReport { moved: 3 });
    assert!(!after.file.exists(), "the emptied file is removed");
    assert_eq!(
        keychain.inner.load(&name("c")).unwrap().as_deref(),
        Some("three")
    );
    assert_eq!(after.load(&name("a")).unwrap().as_deref(), Some("one"));
    assert_eq!(after.migrate().unwrap().moved, 0);
}

/// Data folders hold files sealed under the user's Ratio key, so the move replaces none: a further
/// one gets a name of its own, once.
#[test]
fn migration_keeps_every_ratio_key() {
    let dir = tempfile::tempdir().unwrap();
    let keychain = Arc::new(FakeKeychain::default());
    keychain.on.store(true, Ordering::SeqCst);
    let names: Vec<SecretName> = crate::ratio_key_names().take(4).collect();
    assert_eq!(names[0].as_str(), "imperium.ratio.tape-key");
    keychain.inner.store(&names[0], "k1").unwrap();
    for key in ["k2", "k1", "k3", "k2"] {
        open(dir.path(), &keychain, SecretBackend::EncryptedFile)
            .store(&names[0], key)
            .unwrap();
        let after = open(dir.path(), &keychain, SecretBackend::Keychain);
        assert_eq!(after.migrate().unwrap(), MigrationReport { moved: 1 });
    }
    let held: Vec<Option<String>> = names
        .iter()
        .map(|name| keychain.inner.load(name).unwrap())
        .collect();
    assert_eq!(
        held,
        [
            Some("k1".to_owned()),
            Some("k2".to_owned()),
            Some("k3".to_owned()),
            None
        ]
    );
}

#[test]
fn migration_lets_the_newer_file_copy_replace_the_keychain_value() {
    let dir = tempfile::tempdir().unwrap();
    let keychain = Arc::new(FakeKeychain::default());
    keychain.on.store(true, Ordering::SeqCst);
    keychain.inner.store(&name("a"), "v1").unwrap();
    open(dir.path(), &keychain, SecretBackend::EncryptedFile)
        .store(&name("a"), "v2")
        .unwrap();
    let auto = open(dir.path(), &keychain, SecretBackend::Keychain);
    // Until migrated, the file's newer value is the one read.
    assert_eq!(auto.load(&name("a")).unwrap().as_deref(), Some("v2"));
    assert_eq!(auto.migrate().unwrap().moved, 1);
    assert_eq!(
        keychain.inner.load(&name("a")).unwrap().as_deref(),
        Some("v2")
    );
    assert!(!auto.file.exists());
}

#[test]
fn a_store_that_cannot_remove_the_older_file_copy_fails() {
    let dir = tempfile::tempdir().unwrap();
    let keychain = Arc::new(FakeKeychain::default());
    keychain.on.store(true, Ordering::SeqCst);
    fs::write(dir.path().join("secrets.enc"), "not json").unwrap();
    let auto = open(dir.path(), &keychain, SecretBackend::Keychain);
    let error = auto.store(&name("a"), "new").unwrap_err().to_string();
    assert!(
        error.contains(PASSPHRASE_FILE_ENV) && error.contains("delete it"),
        "{error}"
    );
    let error = auto.migrate().unwrap_err().to_string();
    assert!(error.contains("delete it"), "{error}");
}

#[test]
fn a_client_follows_the_daemons_recorded_backend() {
    use SecretBackend::{EncryptedFile, Keychain};
    for detected in [Keychain, EncryptedFile] {
        // The daemon always uses what it detected.
        assert_eq!(
            choose_backend(Opener::Daemon, Some(EncryptedFile), detected),
            detected
        );
        // A client follows the record, and detects only when there is none.
        for recorded in [Keychain, EncryptedFile] {
            assert_eq!(
                choose_backend(Opener::Client, Some(recorded), detected),
                recorded
            );
        }
        assert_eq!(choose_backend(Opener::Client, None, detected), detected);
    }
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("data").join("secrets.backend");
    assert_eq!(read_backend_record(&record), None);
    write_backend_record(&record, EncryptedFile).unwrap();
    assert_eq!(read_backend_record(&record), Some(EncryptedFile));
    write_backend_record(&record, Keychain).unwrap();
    assert_eq!(read_backend_record(&record), Some(Keychain));
    fs::write(&record, "nonsense").unwrap();
    assert_eq!(read_backend_record(&record), None);
    // A symbolic link at the record is replaced, not written through.
    #[cfg(unix)]
    {
        let target = dir.path().join("target");
        fs::write(&target, "untouched").unwrap();
        fs::remove_file(&record).unwrap();
        std::os::unix::fs::symlink(&target, &record).unwrap();
        write_backend_record(&record, Keychain).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "untouched");
        assert_eq!(read_backend_record(&record), Some(Keychain));
    }
}

#[test]
fn key_and_passphrase_files_over_the_size_limit_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let big = dir.path().join("big");
    fs::write(&big, vec![b'x'; MAX_PRIVATE_FILE_LEN + 1]).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&big, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let error = read_private_file(&big).unwrap_err().to_string();
    assert!(error.contains("larger than"), "{error}");
}

#[test]
fn an_unreadable_leftover_file_makes_a_missing_secret_absent_not_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let keychain = Arc::new(FakeKeychain::default());
    keychain.on.store(true, Ordering::SeqCst);
    keychain.inner.store(&name("here"), "v").unwrap();
    fs::write(dir.path().join("secrets.enc"), "not json").unwrap();
    let auto = open(dir.path(), &keychain, SecretBackend::Keychain);
    assert_eq!(auto.load(&name("here")).unwrap().as_deref(), Some("v"));
    assert_eq!(auto.load(&name("missing")).unwrap(), None);
}

#[test]
fn a_keychain_write_replaces_a_stale_file_copy() {
    let dir = tempfile::tempdir().unwrap();
    let keychain = Arc::new(FakeKeychain::default());
    open(dir.path(), &keychain, SecretBackend::EncryptedFile)
        .store(&name("a"), "old")
        .unwrap();
    keychain.on.store(true, Ordering::SeqCst);
    let auto = open(dir.path(), &keychain, SecretBackend::Keychain);
    auto.store(&name("a"), "new").unwrap();
    assert!(!auto.file.exists());
    assert_eq!(auto.load(&name("a")).unwrap().as_deref(), Some("new"));
    assert!(auto.delete(&name("a")).unwrap());
    assert_eq!(auto.load(&name("a")).unwrap(), None);
}

// Written by the code before argon2 0.6 and chacha20poly1305 0.11 (experimental at f8b01894),
// holding the secret `alpha` = "first value". A secrets file made by an earlier build has to
// keep opening after the dependency bump.
const OLD_PASSPHRASE_FILE: &str = r#"{
  "version": 1,
  "kdf": {
    "kind": "argon2id",
    "salt": "6ACETbmjn95KEAHi0bYl2g==",
    "memory_kib": 8192,
    "iterations": 1,
    "lanes": 1
  },
  "nonce": "7tpxxz4otxxi3CikV1W7/Kjs//BagHNl",
  "ciphertext": "s9mlicmgsyrMDfWr4sAr5cctlMew/4Kvr/ETJ6SRVH7PGz74phus"
}"#;
const OLD_KEY_FILE: &str = r#"{
  "version": 1,
  "kdf": {
    "kind": "keyfile"
  },
  "nonce": "EE//c0uEMI4TpBDneFFkcxD1o6eXAS8/",
  "ciphertext": "tUR7dmHz0X7Q7Oj3dRYVdWLD8H858u0nZzcoRVnDXSpp8JSOJu4T"
}"#;

#[test]
fn a_passphrase_file_made_before_the_dependency_bump_still_opens() {
    let dir = tempfile::tempdir().unwrap();
    write_private(
        &dir.path().join("secrets.enc"),
        OLD_PASSPHRASE_FILE.as_bytes(),
    );
    let store = passphrase_store(dir.path(), "fixture passphrase");
    assert_eq!(
        store.load(&name("alpha")).unwrap().as_deref(),
        Some("first value")
    );
    let error = passphrase_store(dir.path(), "wrong")
        .load(&name("alpha"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("wrong passphrase"), "{error}");
}

#[test]
fn a_key_file_secret_file_made_before_the_dependency_bump_still_opens() {
    let dir = tempfile::tempdir().unwrap();
    write_private(&dir.path().join("secrets.key"), &[7u8; KEY_LEN]);
    write_private(&dir.path().join("secrets.enc"), OLD_KEY_FILE.as_bytes());
    assert_eq!(
        key_file_store(dir.path())
            .load(&name("alpha"))
            .unwrap()
            .as_deref(),
        Some("first value")
    );
}

fn write_private(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }
}

fn filled(store: &FileSecrets) {
    store.store(&name("openrouter"), "sk-one").unwrap();
    store.store(&name("hf.token"), "hf_two").unwrap();
}

fn assert_loads(store: &FileSecrets) {
    assert_eq!(
        store.load(&name("openrouter")).unwrap().as_deref(),
        Some("sk-one")
    );
    assert_eq!(
        store.load(&name("hf.token")).unwrap().as_deref(),
        Some("hf_two")
    );
}

fn passphrase_file(dir: &Path, text: &str) -> std::path::PathBuf {
    let path = dir.join(format!("{text}.key"));
    fs::write(&path, format!("{text}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    path
}

fn crash_at(step: RekeyStep) -> impl Fn(RekeyStep) -> Result<(), SecretError> {
    move |reached| {
        if reached == step {
            Err(SecretError::File("crash".to_string()))
        } else {
            Ok(())
        }
    }
}

#[test]
fn rekeying_a_key_file_store_changes_the_key_and_keeps_every_secret() {
    let dir = tempfile::tempdir().unwrap();
    let store = key_file_store(dir.path());
    filled(&store);
    let old = fs::read(dir.path().join("secrets.key")).unwrap();
    assert_eq!(store.rekey(None).unwrap(), 2);
    assert_ne!(fs::read(dir.path().join("secrets.key")).unwrap(), old);
    assert!(!dir.path().join("secrets.key.new").exists());
    assert_loads(&key_file_store(dir.path()));
}

#[test]
fn rekeying_a_passphrase_store_moves_it_to_the_new_passphrase() {
    let dir = tempfile::tempdir().unwrap();
    let store = passphrase_store(dir.path(), "old");
    filled(&store);
    let file = passphrase_file(dir.path(), "new");
    assert_eq!(store.rekey(Some(&file)).unwrap(), 2);
    assert_loads(&passphrase_store(dir.path(), "new"));
    assert!(
        passphrase_store(dir.path(), "old")
            .load(&name("openrouter"))
            .is_err()
    );
}

#[test]
fn a_crash_at_any_step_of_a_key_file_rekey_leaves_the_store_open() {
    for step in [
        RekeyStep::Start,
        RekeyStep::NewKeyWritten,
        RekeyStep::SecretsWritten,
    ] {
        let dir = tempfile::tempdir().unwrap();
        filled(&key_file_store(dir.path()));
        assert!(
            key_file_store(dir.path())
                .rekey_with(None, &crash_at(step))
                .is_err()
        );
        assert_loads(&key_file_store(dir.path()));
        // Writing and rekeying again from the interrupted state lose nothing either.
        key_file_store(dir.path())
            .store(&name("third"), "v")
            .unwrap();
        assert_loads(&key_file_store(dir.path()));
        assert!(
            key_file_store(dir.path())
                .rekey_with(None, &crash_at(RekeyStep::NewKeyWritten))
                .is_err()
        );
        assert_loads(&key_file_store(dir.path()));
        assert_eq!(key_file_store(dir.path()).rekey(None).unwrap(), 3);
        assert_loads(&key_file_store(dir.path()));
    }
}

#[test]
fn a_crash_at_any_step_of_a_passphrase_rekey_leaves_one_passphrase_working() {
    for (step, works) in [
        (RekeyStep::Start, "old"),
        (RekeyStep::SecretsWritten, "new"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let store = passphrase_store(dir.path(), "old");
        filled(&store);
        let file = passphrase_file(dir.path(), "new");
        assert!(store.rekey_with(Some(&file), &crash_at(step)).is_err());
        assert_loads(&passphrase_store(dir.path(), works));
    }
}

#[test]
fn a_refused_rekey_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    filled(&passphrase_store(dir.path(), "old"));
    let file = passphrase_file(dir.path(), "new");
    let before = fs::read(dir.path().join("secrets.enc")).unwrap();
    assert!(
        passphrase_store(dir.path(), "wrong")
            .rekey(Some(&file))
            .is_err()
    );
    assert!(passphrase_store(dir.path(), "old").rekey(None).is_err());
    assert!(key_file_store(dir.path()).rekey(Some(&file)).is_err());
    assert!(key_file_store(dir.path()).rekey(None).is_err());
    let keychain = Arc::new(FakeKeychain::default());
    assert!(
        open(dir.path(), &keychain, SecretBackend::Keychain)
            .rekey(None)
            .is_err()
    );
    assert_eq!(fs::read(dir.path().join("secrets.enc")).unwrap(), before);
    assert!(!dir.path().join("secrets.key").exists());
    assert!(!dir.path().join("secrets.key.new").exists());
}
