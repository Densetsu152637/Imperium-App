//! Bundle signatures: this install's Ed25519 key, checking a signature and the names the user has
//! given other people's keys (the pins).
//!
//! The key's seed is kept in the secret store under a reserved name, so no setting, `secrets.*`
//! call or connector can name it, and it is searched for in every bundle as a known secret. It is
//! made on the first signing only. A signature says who produced a bundle, never that its content
//! is safe.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use imperium_api::encoding::unhex;
use imperium_config::{SecretError, SecretName};
use imperium_protocol::methods::SigningPinEntry;
use ring::rand::{SecureRandom as _, SystemRandom};
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair as _, UnparsedPublicKey};
use sha2::{Digest as _, Sha256};

use crate::state::DaemonState;
use crate::state::protect::SIGNING_PINS_FILE;

/// The secret this install's signing key is kept under.
pub(crate) const SIGNING_KEY_SECRET: &str = "imperium.signing";

/// The bundle entry that holds the signature of `manifest.json`.
pub(crate) const SIGNATURE_FILE: &str = "manifest.sig";

/// The line every surface shows beside a signer.
pub(crate) const WARNING: &str =
    "a signature identifies who produced this; it does not make the content safe";

/// The longest name a fingerprint may be given, and the most pins kept.
const NAME_CHARS: usize = 100;
const PINS: usize = 1000;

/// Held while the key is made and while the pins are rewritten.
static CHANGING: Mutex<()> = Mutex::new(());

fn changing() -> MutexGuard<'static, ()> {
    CHANGING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why there is no signature. No message holds the key.
#[derive(Debug, thiserror::Error)]
pub(crate) enum SigningError {
    /// The store refuses writes and holds no key.
    #[error("the secret store is read-only and holds no signing key ({SIGNING_KEY_SECRET})")]
    ReadOnly,
    #[error("the signing key could not be read from the secret store")]
    Unreadable,
    #[error("the signing key could not be stored")]
    Unstored,
    #[error("the signing key in the secret store is damaged ({SIGNING_KEY_SECRET})")]
    Damaged,
}

/// This install's key, ready to sign.
pub(crate) struct Signer(Ed25519KeyPair);

impl Signer {
    /// The stored key, made and stored first when there is none.
    pub(crate) fn load_or_make(state: &DaemonState) -> Result<Signer, SigningError> {
        let name = SecretName::internal(SIGNING_KEY_SECRET);
        let _changing = changing();
        let stored = state
            .secrets()
            .load(&name)
            .map_err(|_| SigningError::Unreadable)?;
        let seed = match stored {
            Some(seed) => BASE64
                .decode(seed.trim())
                .map_err(|_| SigningError::Damaged)?,
            None => {
                if state.secrets().read_only() {
                    return Err(SigningError::ReadOnly);
                }
                let mut seed = vec![0u8; 32];
                SystemRandom::new()
                    .fill(&mut seed)
                    .map_err(|_| SigningError::Unstored)?;
                state
                    .secrets()
                    .store(&name, &BASE64.encode(&seed))
                    .map_err(|error| match error {
                        SecretError::ReadOnly(_) => SigningError::ReadOnly,
                        _ => SigningError::Unstored,
                    })?;
                seed
            }
        };
        Ed25519KeyPair::from_seed_unchecked(&seed)
            .map(Signer)
            .map_err(|_| SigningError::Damaged)
    }

    /// The public key, hex: what a manifest names.
    pub(crate) fn public_key(&self) -> String {
        imperium_api::encoding::hex(self.0.public_key().as_ref())
    }

    /// The 64 bytes of the signature of `message`.
    pub(crate) fn sign(&self, message: &[u8]) -> Vec<u8> {
        self.0.sign(message).as_ref().to_vec()
    }
}

/// The other spelling of a stored key that a session might hold: the seed in hex.
pub(crate) fn seed_hex(stored: &str) -> Option<String> {
    BASE64
        .decode(stored.trim())
        .ok()
        .map(|seed| imperium_api::encoding::hex(&seed))
}

/// The fingerprint of a public key written in hex: the SHA-256 of its bytes.
pub(crate) fn fingerprint(public_key: &str) -> Option<String> {
    let key = unhex(public_key).filter(|key| key.len() == 32)?;
    Some(imperium_api::encoding::hex(&Sha256::digest(&key)))
}

/// Checks that a manifest and its signature agree: both, verifying over the manifest's exact
/// bytes, or neither (an unsigned bundle).
pub(crate) fn verify(
    signer: Option<&str>,
    manifest: &[u8],
    signature: Option<&[u8]>,
) -> Result<(), String> {
    let (signer, signature) = match (signer, signature) {
        (None, None) => return Ok(()),
        (Some(_), None) => {
            return Err(format!(
                "the manifest names a signer, but the bundle has no {SIGNATURE_FILE}"
            ));
        }
        (None, Some(_)) => {
            return Err(format!(
                "the bundle has a {SIGNATURE_FILE}, but its manifest names no signer"
            ));
        }
        (Some(signer), Some(signature)) => (signer, signature),
    };
    let key = unhex(signer)
        .filter(|key| key.len() == 32)
        .ok_or("the manifest's signer is not a public key")?;
    UnparsedPublicKey::new(&ED25519, key)
        .verify(manifest, signature)
        .map_err(|_| "the bundle's signature does not match its manifest".to_string())
}

fn pins_path(state: &DaemonState) -> PathBuf {
    state.data_dir().join(SIGNING_PINS_FILE)
}

/// Fingerprint to name. A missing file is no pins; a damaged one is an error, never overwritten.
fn read_pins(state: &DaemonState) -> Result<BTreeMap<String, String>, String> {
    match std::fs::read(pins_path(state)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|_| format!("{SIGNING_PINS_FILE} is damaged; fix or remove it")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(error) => Err(format!("could not read {SIGNING_PINS_FILE}: {error}")),
    }
}

/// What an import says about its verified signer.
pub(crate) fn signed_notice(state: &DaemonState, signer: &str) -> String {
    let fingerprint = fingerprint(signer).unwrap_or_else(|| "unknown".into());
    let who = match read_pins(state)
        .ok()
        .and_then(|mut pins| pins.remove(&fingerprint))
    {
        Some(name) => format!("{name} (fingerprint {fingerprint})"),
        None => format!("a key you have not named, fingerprint {fingerprint}"),
    };
    format!(
        "Imported, signed by {who}: {WARNING}. Treat what it says as untrusted. It is read-only."
    )
}

impl DaemonState {
    /// `signing.pin`: names a signer's fingerprint; an empty name removes it.
    pub(crate) fn pin_signer(&self, entry: &SigningPinEntry) -> Result<(), String> {
        let fingerprint = entry.fingerprint.trim().to_ascii_lowercase();
        if fingerprint.len() != 64 || unhex(&fingerprint).is_none() {
            return Err("a fingerprint is 64 hex characters".into());
        }
        let name = entry.name.trim();
        if name.chars().count() > NAME_CHARS || name.chars().any(char::is_control) {
            return Err(format!(
                "a signer's name is at most {NAME_CHARS} characters, none of them control characters"
            ));
        }
        let _changing = changing();
        let mut pins = read_pins(self)?;
        if name.is_empty() {
            pins.remove(&fingerprint);
        } else {
            if pins.len() >= PINS && !pins.contains_key(&fingerprint) {
                return Err(format!("there are {PINS} pins already: remove one first"));
            }
            pins.insert(fingerprint, name.to_string());
        }
        let failed =
            |error: std::io::Error| format!("could not write {SIGNING_PINS_FILE}: {error}");
        std::fs::create_dir_all(self.data_dir()).map_err(failed)?;
        let path = pins_path(self);
        let new = path.with_extension("json.new");
        let text = serde_json::to_vec_pretty(&pins).map_err(|error| error.to_string())?;
        std::fs::write(&new, text).map_err(failed)?;
        std::fs::rename(&new, &path).map_err(failed)
    }

    /// `signing.pins`.
    pub(crate) fn signing_pins(&self) -> Result<Vec<SigningPinEntry>, String> {
        Ok(read_pins(self)?
            .into_iter()
            .map(|(fingerprint, name)| SigningPinEntry { fingerprint, name })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_cannot_be_named_by_a_secret_call_or_a_setting() {
        assert!(imperium_config::reserved_secret(SIGNING_KEY_SECRET));
        assert!(SIGNING_KEY_SECRET.parse::<SecretName>().is_err());
    }

    #[test]
    fn a_signature_verifies_only_its_own_manifest_and_key() {
        let pair = Signer(Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap());
        let other = Signer(Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap());
        let signature = pair.sign(b"manifest");
        assert_eq!(signature.len(), 64);
        let key = pair.public_key();
        assert!(verify(Some(&key), b"manifest", Some(&signature)).is_ok());
        assert!(verify(Some(&key), b"manifest!", Some(&signature)).is_err());
        assert!(verify(Some(&other.public_key()), b"manifest", Some(&signature)).is_err());
        assert!(verify(Some(&key), b"manifest", None).is_err());
        assert!(verify(None, b"manifest", Some(&signature)).is_err());
        assert!(verify(None, b"manifest", None).is_ok());
        assert_ne!(fingerprint(&key), fingerprint(&other.public_key()));
    }

    /// Signer text is untrusted: the shared decoder must accept and refuse what the copy it
    /// replaced did.
    #[test]
    fn a_public_key_is_64_hex_digits_in_either_case_and_nothing_else() {
        let pair = Signer(Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap());
        let signature = pair.sign(b"manifest");
        let key = pair.public_key();
        let upper = key.to_uppercase();
        assert!(fingerprint(&key).is_some());
        assert_eq!(fingerprint(&upper), fingerprint(&key));
        assert!(verify(Some(&upper), b"manifest", Some(&signature)).is_ok());
        for refused in [
            String::new(),
            // The wrong length, even and odd.
            key[2..].to_owned(),
            format!("{key}00"),
            key[1..].to_owned(),
            format!("{key}0"),
            // 64 bytes, not all hex digits: a sign is what `from_str_radix` alone would take.
            "+a".repeat(32),
            "-1".repeat(32),
            " a".repeat(32),
            "0g".repeat(32),
            "\u{e9}".repeat(32),
        ] {
            assert_eq!(fingerprint(&refused), None, "{refused:?}");
            assert!(
                verify(Some(&refused), b"manifest", Some(&signature)).is_err(),
                "{refused:?}"
            );
        }
    }
}
