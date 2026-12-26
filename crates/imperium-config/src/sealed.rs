//! Text files Imperium seals under a key of its own from the secret store, so that the store holds
//! that one key and not the data: XChaCha20-Poly1305 with a random nonce, bound to a context
//! (what the file is and whose), so one sealed file cannot stand in for another.

use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use zeroize::Zeroizing;

use crate::secrets::SecretError;
use crate::secrets_file::{create_private_dir, file_error, fill_random, write_private_atomically};

/// Names the format, and starts every sealed text.
const FORMAT: &str = "imperium-sealed-1:";
const NONCE_LEN: usize = 24;
/// How often a write is tried: on Windows a virus scanner or indexer that has the old file open
/// makes the rename over it fail for a moment.
const WRITE_TRIES: u32 = 5;

/// Seals `plain` under `key` for `context`. The context is not stored: [`open_sealed`] must be
/// given the same one.
///
/// # Errors
///
/// When the operating system gives no random nonce.
pub fn seal(key: &[u8; 32], context: &str, plain: &[u8]) -> Result<String, SecretError> {
    let mut nonce = [0u8; NONCE_LEN];
    fill_random(&mut nonce)?;
    let sealed = XChaCha20Poly1305::new_from_slice(key)
        .map_err(|_| file_error("the sealing key is the wrong length"))?
        .encrypt(
            &XNonce::from(nonce),
            Payload {
                msg: plain,
                aad: context.as_bytes(),
            },
        )
        .map_err(|_| file_error("could not seal the text"))?;
    Ok(format!(
        "{FORMAT}{}",
        BASE64.encode([&nonce[..], &sealed[..]].concat())
    ))
}

/// What [`seal`] sealed under `key` for `context`; `None` when the text is anything else (another
/// key or context, or changed since).
pub fn open_sealed(key: &[u8; 32], context: &str, text: &str) -> Option<Zeroizing<Vec<u8>>> {
    let bytes = BASE64.decode(text.trim().strip_prefix(FORMAT)?).ok()?;
    let (nonce, sealed) = bytes.split_at_checked(NONCE_LEN)?;
    XChaCha20Poly1305::new_from_slice(key)
        .ok()?
        .decrypt(
            &XNonce::try_from(nonce).ok()?,
            Payload {
                msg: sealed,
                aad: context.as_bytes(),
            },
        )
        .ok()
        .map(Zeroizing::new)
}

/// Replaces the file at `path` with a sealed text, atomically and durably, readable by its owner
/// only. Its folder is made when it is missing.
///
/// # Errors
///
/// When the file cannot be written; the old one is then unchanged.
pub fn write_sealed_file(path: &Path, text: &str) -> Result<(), SecretError> {
    if let Some(parent) = path.parent() {
        create_private_dir(parent)?;
    }
    let mut tried = 1;
    loop {
        match write_private_atomically(path, text.as_bytes()) {
            Err(_) if cfg!(windows) && tried < WRITE_TRIES => {
                std::thread::sleep(std::time::Duration::from_millis(10 << tried));
                tried += 1;
            }
            written => return written,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sealed_text_opens_only_with_its_key_and_context_and_unchanged() {
        let sealed = seal(&[1; 32], "key of s1", b"secret").unwrap();
        assert!(!sealed.contains("secret"));
        assert_eq!(
            open_sealed(&[1; 32], "key of s1", &sealed).unwrap()[..],
            b"secret"[..]
        );
        assert!(open_sealed(&[2; 32], "key of s1", &sealed).is_none());
        assert!(open_sealed(&[1; 32], "key of s2", &sealed).is_none());
        let mut changed = BASE64.decode(sealed.strip_prefix(FORMAT).unwrap()).unwrap();
        *changed.last_mut().unwrap() ^= 1;
        let changed = format!("{FORMAT}{}", BASE64.encode(changed));
        assert!(open_sealed(&[1; 32], "key of s1", &changed).is_none());
        for other in ["", FORMAT, "imperium-sealed-1:AAAA", "not sealed"] {
            assert!(open_sealed(&[1; 32], "key of s1", other).is_none());
        }
        // The same text is sealed differently each time.
        assert_ne!(sealed, seal(&[1; 32], "key of s1", b"secret").unwrap());
    }

    #[test]
    fn a_sealed_file_is_replaced_and_its_folder_made() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a/b.sealed");
        write_sealed_file(&path, "one").unwrap();
        write_sealed_file(&path, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "two");
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1,
            "no temporary file is left"
        );
    }
}
