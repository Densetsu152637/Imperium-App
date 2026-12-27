//! This computer's Noise private key. The phone listener and the pool both name the computer by
//! it, so the one secret is read and made here.

use std::sync::{Mutex, PoisonError};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use imperium_config::{SecretName, SecretStore};
use imperium_remote_proto::keys::{KEY_LEN, NoiseKeypair};

/// The secret that holds it. Written as hex; a pool of an earlier build wrote URL-safe base64.
pub(crate) const NOISE_KEY_SECRET: &str = "imperium.remote.noise";

/// The stored key, made and stored on first use. One that is stored but is not a key is an error,
/// never replaced: every paired phone and computer knows this one by it.
pub(crate) fn load_or_create(secrets: &dyn SecretStore) -> Result<NoiseKeypair, String> {
    static MAKING: Mutex<()> = Mutex::new(());
    let _making = MAKING.lock().unwrap_or_else(PoisonError::into_inner);
    let name = SecretName::internal(NOISE_KEY_SECRET);
    if let Some(stored) = secrets.load(&name).map_err(|error| error.to_string())? {
        let private =
            decode(&stored).ok_or_else(|| format!("{NOISE_KEY_SECRET} does not hold a key"))?;
        return Ok(NoiseKeypair::from_private(&private));
    }
    let key = NoiseKeypair::generate();
    let text: String = key
        .private_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    secrets
        .store(&name, &text)
        .map_err(|error| error.to_string())?;
    Ok(key)
}

/// The two forms differ in length: 64 characters of hex, or 43 of base64.
fn decode(text: &str) -> Option<[u8; KEY_LEN]> {
    if text.len() == KEY_LEN * 2 && text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        let mut out = [0u8; KEY_LEN];
        for (at, byte) in out.iter_mut().enumerate() {
            *byte = u8::from_str_radix(text.get(at * 2..at * 2 + 2)?, 16).ok()?;
        }
        return Some(out);
    }
    URL_SAFE_NO_PAD.decode(text).ok()?.try_into().ok()
}
