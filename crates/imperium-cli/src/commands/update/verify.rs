//! The download's signature: minisign, as `tauri signer sign` writes it (the whole signature file
//! in base64), checked against the desktop updater's public key in `tauri.conf.json`.

use anyhow::{Context, anyhow};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use minisign_verify::{PublicKey, Signature};

const TAURI_CONF: &str = include_str!("../../../../../apps/desktop/src-tauri/tauri.conf.json");

/// The key as the configuration holds it; empty (every download refused) if it is not there.
pub(super) static PUBLIC_KEY: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    serde_json::from_str::<serde_json::Value>(TAURI_CONF)
        .ok()
        .and_then(|conf| {
            conf.pointer("/plugins/updater/pubkey")?
                .as_str()
                .map(str::to_string)
        })
        .unwrap_or_default()
});

fn text(encoded: &str) -> anyhow::Result<String> {
    Ok(String::from_utf8(STANDARD.decode(encoded.trim())?)?)
}

pub(super) fn signature(data: &[u8], signature: &str, public_key: &str) -> anyhow::Result<()> {
    let key = PublicKey::decode(&text(public_key).context("the public key could not be read")?)
        .map_err(|error| anyhow!("the public key could not be read: {error}"))?;
    let signature = Signature::decode(&text(signature).context("the signature could not be read")?)
        .map_err(|error| anyhow!("the signature could not be read: {error}"))?;
    key.verify(data, &signature, true)
        .map_err(|error| anyhow!("the download's signature does not hold: {error}"))
}

/// A throwaway key's signature of `DATA`, for the tests.
#[cfg(test)]
pub(super) mod fixture {
    pub(crate) const DATA: &[u8] = b"imperium update fixture\n";
    pub(crate) const PUBLIC_KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHRlc3Qga2V5ClJXU3h3MFk1bnY4QkZYYXQxMlFpbHJWTStPd2RVSVhwVldLcG0yNlMrdkJtcy9Cd2dEamwrc2p6Cg==";
    pub(crate) const SIGNATURE: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHRlc3Qgc2lnbmF0dXJlClJVU3h3MFk1bnY4QkZRVUczTktieUdmL3ZNY2NuVkRmKzQ3QmFOVGNYcVRBV284dU50QnFOdkthNTJNZDNLZGZrRUpDTlo2TlhlOGY3VENJenVPNVovdVNvbmJKdWJweCtncz0KdHJ1c3RlZCBjb21tZW50OiB0aW1lc3RhbXA6MApQU213RlpIT2h3ZWVadjBkMDF2aGxkUk9QSXFRZERiSTh5N1NMVVdMaU8yZXVNemIzeG5Scm14MmF1MklycTJjUnNtNGFpVytDOTRaa0Z5T29qSWRBQT09Cg==";
}
