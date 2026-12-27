//! The secret name of a server saved in the desktop app. The app stores the token under it, and
//! the daemon's redaction needs it to know that value: an OS keychain cannot list its names.

use sha2::{Digest as _, Sha256};

use crate::SecretName;

/// Derived from the profile name, address and key pin together, so a bearer stored for one
/// server cannot be looked up for a profile of the same name that names another address or key.
/// `pin` is in its canonical text form.
#[must_use]
pub fn desktop_server_secret(name: &str, url: &str, pin: &str) -> Option<SecretName> {
    let identity = serde_json::to_vec(&("tls", name, url, pin)).ok()?;
    // 160 bits: a secret name holds at most 64 characters.
    let id: String = Sha256::digest(identity)
        .iter()
        .take(20)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("remote.desktop.{id}").parse().ok()
}
