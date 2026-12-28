//! Caller keys (protocol 0.109): the right of whoever created a session to allow that session's
//! permission requests, and only that session's.
//!
//! The Claude harness (`imperium mcp-serve`) starts sessions for an outside agent and answers
//! their requests as a subagent's caller would. Its daemon connection is not a fixed thing: it
//! connects again by itself when the connection drops, and the new connection may come in over
//! loopback TCP, where the daemon cannot see which process is calling. A right tied to the
//! connection would be lost there; one tied to the harness's process id would be lost to a
//! restarted daemon and could not be checked over TCP at all. So the right is a secret: the
//! daemon mints a random key when the session is created, gives it to the creating connection
//! only, and keeps the key's SHA-256 (in memory and in the session's `.meta.json`, so it
//! survives a daemon restart: resuming the session carries the digest into its rewritten
//! record, [`DaemonState::restore_caller_key`]). Whoever presents the key with `session.respond` may allow that
//! session's requests; the harness keeps the key in its own process memory, never in a tool
//! result, so it lives exactly as long as the MCP client that started the session.
//!
//! A key is minted only for a creating connection that passes the person check every grant
//! passes ([`crate::peer::may_grant`]): a process of the user's own on the local socket, not one
//! an agent ran (which carries the spawn mark) and not on a server. An Imperium agent that starts
//! `imperium mcp-serve` or calls `session.create` itself therefore gets no key and cannot approve
//! its own work. The presenting connection is checked again where the daemon can tell (see
//! `Connection::caller_key_gate`). The key is per session, so it never answers another
//! session; a branch or a rewound fork of the session does not inherit it (both strip
//! [`META_FIELD`] from the copied record), while archiving and unarchiving keep it.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use imperium_api::encoding::hex;
use sha2::{Digest, Sha256};

use super::DaemonState;

/// The `.meta.json` field holding the hex SHA-256 of a session's caller key.
pub(super) const META_FIELD: &str = "caller_key_sha256";

/// The SHA-256 of each session's caller key, by session id: those minted since the daemon
/// started, and those a resume read back from a session's `.meta.json`.
#[derive(Debug, Default)]
pub(crate) struct CallerKeys(Mutex<HashMap<String, [u8; 32]>>);

fn digest(key: &str) -> [u8; 32] {
    Sha256::digest(key.as_bytes()).into()
}

fn unhex(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.is_ascii() {
        return None;
    }
    let mut out = [0u8; 32];
    for (index, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// Compares two digests in time that does not depend on where they differ.
fn same(left: &[u8; 32], right: &[u8; 32]) -> bool {
    left.iter()
        .zip(right)
        .fold(0u8, |differs, (a, b)| differs | (a ^ b))
        == 0
}

impl DaemonState {
    /// Mints a caller key for session `id` and records its digest; returns the key, which only
    /// the creating connection is given. The caller has already decided that connection may
    /// have one.
    pub(crate) fn mint_caller_key(&self, id: &str) -> String {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).expect("the OS random source is available");
        let key = hex(&bytes);
        let digest = digest(&key);
        self.caller_keys
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.to_string(), digest);
        self.update_meta(id, |meta| {
            meta.insert(META_FIELD.into(), hex(&digest).into());
        });
        key
    }

    /// Carries session `id`'s caller-key digest over a resume: `meta` is its record as read
    /// before the resume rewrote it from scratch, so the digest goes back into the new record
    /// (and memory), as the bound pull request and a deferred brief do. A record without one
    /// (never minted, or a branch or fork that stripped it) restores nothing.
    pub(super) fn restore_caller_key(&self, id: &str, meta: &serde_json::Value) {
        let Some(digest) = meta[META_FIELD].as_str().and_then(unhex) else {
            return;
        };
        self.caller_keys
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.to_string(), digest);
        self.update_meta(id, |meta| {
            meta.insert(META_FIELD.into(), hex(&digest).into());
        });
    }

    /// Whether `key` is session `id`'s caller key. Only the map is consulted: every running
    /// session got its digest there when it was created or resumed
    /// ([`restore_caller_key`](Self::restore_caller_key)), so a session missing from it never
    /// had a key (or is not running) and matches nothing.
    pub(crate) fn caller_key_matches(&self, id: &str, key: &str) -> bool {
        let presented = digest(key);
        let stored = self
            .caller_keys
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .copied();
        stored.is_some_and(|stored| same(&stored, &presented))
    }

    /// Forgets session `id`'s caller-key digest, once the session is deleted.
    pub(super) fn forget_caller_key(&self, id: &str) {
        self.caller_keys
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
    }

    /// Whether the daemon holds a caller-key digest for session `id` in memory.
    #[cfg(test)]
    pub(crate) fn holds_caller_key(&self, id: &str) -> bool {
        self.caller_keys
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_digest_survives_its_hex_form() {
        let digest = digest("k");
        assert_eq!(unhex(&hex(&digest)), Some(digest));
        assert_eq!(unhex("zz"), None);
        assert_eq!(unhex(&"é".repeat(32)), None);
        assert!(same(&digest, &digest));
        assert!(!same(&digest, &super::digest("other")));
    }
}
