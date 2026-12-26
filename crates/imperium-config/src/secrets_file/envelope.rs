//! The sealed file's envelope and its key derivation.

use super::private_file::file_error;
use crate::secrets::SecretError;
use argon2::Algorithm;
use argon2::Argon2;
use argon2::Params;
use argon2::Version;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use std::fmt;
use std::path::Path;
use zeroize::Zeroizing;

pub(super) const FORMAT_VERSION: u32 = 1;
pub(super) const KEY_LEN: usize = 32;
pub(super) const NONCE_LEN: usize = 24;
pub(super) const SALT_LEN: usize = 16;
/// What a file's recorded Argon2id cost may be, checked before deriving anything: a hostile or
/// corrupt file must not be able to ask for 4 TiB of memory.
pub(super) const MIN_MEMORY_KIB: u32 = 8 * 1024;
pub(super) const MAX_MEMORY_KIB: u32 = 1024 * 1024;
pub(super) const MAX_ITERATIONS: u32 = 10;
pub(super) const MAX_LANES: u32 = 8;
/// Argon2id cost for new passphrase files (the cost of an existing file is read from it).
pub(super) const DEFAULT_KDF: KdfCost = KdfCost {
    memory_kib: 64 * 1024,
    iterations: 3,
    lanes: 1,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct KdfCost {
    pub(super) memory_kib: u32,
    pub(super) iterations: u32,
    pub(super) lanes: u32,
}

/// How the file's key is derived; stored in the file and authenticated with the contents.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum KdfHeader {
    Keyfile,
    Argon2id {
        salt: String,
        #[serde(flatten)]
        cost: KdfCost,
    },
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Envelope {
    pub(super) version: u32,
    pub(super) kdf: KdfHeader,
    pub(super) nonce: String,
    pub(super) ciphertext: String,
}

impl Envelope {
    /// The bytes bound to the ciphertext, so a tampered version or KDF header fails to decrypt.
    pub(super) fn associated_data(version: u32, kdf: &KdfHeader) -> Vec<u8> {
        let kdf = serde_json::to_string(kdf).unwrap_or_default();
        format!("imperium-secrets|{version}|{kdf}").into_bytes()
    }
}

/// Parses the file strictly: no unknown or extra fields anywhere, including the KDF header (a
/// key-file header carries nothing, a passphrase header carries exactly a salt and a cost).
pub(super) fn parse_envelope(text: &str, path: &Path) -> Result<Envelope, SecretError> {
    let invalid = |error: &dyn fmt::Display| {
        file_error(format!(
            "{} is not a valid secret file: {error}",
            path.display()
        ))
    };
    let value: serde_json::Value = serde_json::from_str(text).map_err(|e| invalid(&e))?;
    let envelope: Envelope = serde_json::from_value(value.clone()).map_err(|e| invalid(&e))?;
    let canonical = serde_json::to_value(&envelope.kdf).map_err(|e| invalid(&e))?;
    if value.get("kdf") != Some(&canonical) {
        return Err(invalid(
            &"the key derivation header has missing or extra fields",
        ));
    }
    Ok(envelope)
}

pub(super) fn derive_key(
    passphrase: &[u8],
    salt: &[u8],
    cost: KdfCost,
) -> Result<Zeroizing<[u8; KEY_LEN]>, SecretError> {
    let in_bounds = (MIN_MEMORY_KIB..=MAX_MEMORY_KIB).contains(&cost.memory_kib)
        && (1..=MAX_ITERATIONS).contains(&cost.iterations)
        && (1..=MAX_LANES).contains(&cost.lanes)
        && (8..=64).contains(&salt.len());
    if !in_bounds {
        return Err(file_error(
            "the secret file's key settings are outside the allowed range (memory 8 MiB to 1 GiB, 1 to 10 passes, 1 to 8 lanes)",
        ));
    }
    let params = Params::new(cost.memory_kib, cost.iterations, cost.lanes, Some(KEY_LEN)).map_err(
        |error| {
            file_error(format!(
                "the secret file's key settings are invalid: {error}"
            ))
        },
    )?;
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(passphrase, salt, &mut key[..])
        .map_err(|error| file_error(format!("could not derive the key: {error}")))?;
    Ok(key)
}

pub(super) fn decode(text: &str, what: &str) -> Result<Vec<u8>, SecretError> {
    BASE64
        .decode(text)
        .map_err(|_| file_error(format!("the secret file's {what} is not valid base64")))
}

/// Fills `buffer` from the operating system's random source.
pub(crate) fn fill_random(buffer: &mut [u8]) -> Result<(), SecretError> {
    getrandom::fill(buffer)
        .map_err(|error| file_error(format!("the system's random source failed: {error}")))
}
