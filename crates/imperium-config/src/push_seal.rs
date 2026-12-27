//! The sealed title of a push notification: XChaCha20-Poly1305 under the key the computer gave
//! the phone over their end-to-end channel, with a random 24-byte nonce and the associated data
//! `imperium-push/v1 || handle || counter`. The blob is `counter (8, big-endian) || nonce ||
//! ciphertext`, at most 256 bytes, so neither the relay nor a push service can read it, change
//! it, move it to another handle or replay it.

use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};

use crate::secrets_file::fill_random;

const LABEL: &[u8] = b"imperium-push/v1";
const COUNTER_LEN: usize = 8;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
/// The most bytes a sealed title may take.
const MAX_SEALED: usize = 256;
/// The longest title that fits.
const MAX_TITLE: usize = MAX_SEALED - COUNTER_LEN - NONCE_LEN - TAG_LEN;

/// A push title the phone accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushTitle {
    /// Keep it: a later blob must carry a higher one.
    pub counter: u64,
    /// The title, as the computer wrote it. Untrusted text: show it, never act on it.
    pub title: String,
}

fn associated(handle: &[u8; 16], counter: [u8; COUNTER_LEN]) -> Vec<u8> {
    [LABEL, handle, &counter].concat()
}

/// Seals a title, cut to what fits. `None` without a random nonce.
#[must_use]
pub fn seal_push(key: &[u8; 32], handle: &[u8; 16], counter: u64, title: &str) -> Option<Vec<u8>> {
    let mut end = title.len().min(MAX_TITLE);
    while !title.is_char_boundary(end) {
        end -= 1;
    }
    let mut nonce = [0u8; NONCE_LEN];
    fill_random(&mut nonce).ok()?;
    let counter = counter.to_be_bytes();
    let sealed = XChaCha20Poly1305::new_from_slice(key)
        .ok()?
        .encrypt(
            &XNonce::from(nonce),
            Payload {
                msg: &title.as_bytes()[..end],
                aad: &associated(handle, counter),
            },
        )
        .ok()?;
    Some([&counter[..], &nonce, &sealed].concat())
}

/// Opens a blob on the phone. `None` for a forged or changed blob, another key or handle, or a
/// counter that is not higher than `last_counter` (a replay).
#[must_use]
pub fn open_push(
    key: &[u8; 32],
    handle: &[u8; 16],
    last_counter: u64,
    sealed: &[u8],
) -> Option<PushTitle> {
    if sealed.len() > MAX_SEALED {
        return None;
    }
    let (counter, rest) = sealed.split_first_chunk::<COUNTER_LEN>()?;
    let (nonce, ciphertext) = rest.split_first_chunk::<NONCE_LEN>()?;
    let plain = XChaCha20Poly1305::new_from_slice(key)
        .ok()?
        .decrypt(
            &XNonce::from(*nonce),
            Payload {
                msg: ciphertext,
                aad: &associated(handle, *counter),
            },
        )
        .ok()?;
    let counter = u64::from_be_bytes(*counter);
    (counter > last_counter).then(|| PushTitle {
        counter,
        title: String::from_utf8_lossy(&plain).into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blob_opens_only_with_its_key_and_handle_and_only_once() {
        let sealed = seal_push(&[1; 32], &[2; 16], 5, "Approval needed").unwrap();
        let opened = open_push(&[1; 32], &[2; 16], 4, &sealed).unwrap();
        assert_eq!(opened.title, "Approval needed");
        assert_eq!(opened.counter, 5);
        assert!(open_push(&[3; 32], &[2; 16], 4, &sealed).is_none(), "key");
        assert!(
            open_push(&[1; 32], &[3; 16], 4, &sealed).is_none(),
            "handle"
        );
        assert!(
            open_push(&[1; 32], &[2; 16], 5, &sealed).is_none(),
            "replay"
        );
        assert!(open_push(&[1; 32], &[2; 16], 9, &sealed).is_none(), "lower");
        for at in [0, 8, sealed.len() - 1] {
            let mut forged = sealed.clone();
            forged[at] ^= 1;
            assert!(open_push(&[1; 32], &[2; 16], 0, &forged).is_none(), "{at}");
        }
        assert!(open_push(&[1; 32], &[2; 16], 0, &sealed[..30]).is_none());
    }

    #[test]
    fn a_long_title_is_cut_to_fit() {
        let sealed = seal_push(&[1; 32], &[2; 16], 1, &"é".repeat(400)).unwrap();
        assert!(sealed.len() <= MAX_SEALED);
        let title = open_push(&[1; 32], &[2; 16], 0, &sealed).unwrap().title;
        assert_eq!(title, "é".repeat(MAX_TITLE / 2));
    }
}
