//! The key the scope store signs its files with.
//!
//! Every file of a session's scope store carries a [`Tag`]: a keyed hash (HMAC-SHA256, its first
//! 128 bits) of what the file holds and where it belongs, that is the session, the agent's folder
//! and the entry's name ([`Binding`]). A file that was changed, copied into another session or
//! agent's folder, or written by anything but the daemon does not verify, and the store then reads
//! it as untrusted ([`crate::scope_store`]).
//!
//! The keys live in `<data>/keys/scope-store.key`, readable by the user alone, in a folder that no
//! file tool reads or writes and that commands in the OS and container tiers cannot see. The newest
//! key signs. Once it is [`ROTATE_AFTER_MS`] old a new one takes its place; the older ones stay, so
//! the files they signed still verify, and a file is signed again on its next write. A missing file
//! makes a new key, and what the lost one signed no longer verifies. The key never enters a
//! conversation, a log or an export.
//!
//! This is no protection against another process of the same user, which can read the file.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use imperium_api::encoding::hex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::spill::refuse_link;

/// The folder of the data folder that holds the daemon's signing keys.
pub const KEYS_DIR: &str = "keys";
const KEY_FILE: &str = "scope-store.key";
/// What a key file that cannot be read is renamed to, so a new one can be made.
const DAMAGED_FILE: &str = "scope-store.key.damaged";
/// The folder of the data folder the journals, and the scope stores beside them, are in.
const SESSIONS_DIR: &str = "sessions";
const FORMAT_VERSION: u32 = 1;
/// How old the newest key may be when it signs: 90 days.
pub(crate) const ROTATE_AFTER_MS: u64 = 90 * 24 * 60 * 60 * 1000;
const KEY_BYTES: usize = 32;
const KEY_ID_BYTES: usize = 4;
/// The bytes of the hash a tag keeps.
const MAC_BYTES: usize = 16;
/// The block size of SHA-256, which HMAC pads its key to.
const BLOCK_BYTES: usize = 64;

/// One writer at a time makes or rotates the key file (one daemon owns a data folder).
static KEY_FILE_LOCK: Mutex<()> = Mutex::new(());

/// The keys folder for the scope folder `scopes` (`<data>/sessions/<id>.scopes`): `<data>/keys`.
/// Journals kept anywhere else (an evaluation's, a test's) have it beside them.
pub(crate) fn keys_dir_for(scopes: &Path) -> PathBuf {
    let folder = scopes.parent().unwrap_or(Path::new(""));
    folder
        .parent()
        .filter(|_| folder.file_name().is_some_and(|name| name == SESSIONS_DIR))
        .unwrap_or(folder)
        .join(KEYS_DIR)
}

/// What a file's tag says: which key made it, and the keyed hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Tag {
    key_id: String,
    mac: String,
}

/// Where a file belongs: a tag holds for this place only.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Binding<'a> {
    pub(crate) session: &'a str,
    /// The agent's folder.
    pub(crate) agent: &'a str,
    /// The file's name without its extension: a scope id, or `index`.
    pub(crate) entry: &'a str,
}

impl Binding<'_> {
    /// The binding and `bytes` as one message, each part after its length so none can run into
    /// the next.
    fn message(&self, bytes: &[u8]) -> Vec<u8> {
        let mut message = Vec::with_capacity(bytes.len() + 128);
        for part in [
            self.session.as_bytes(),
            self.agent.as_bytes(),
            self.entry.as_bytes(),
            bytes,
        ] {
            let len = u64::try_from(part.len()).unwrap_or(u64::MAX);
            message.extend_from_slice(&len.to_le_bytes());
            message.extend_from_slice(part);
        }
        message
    }
}

/// One key as the key file holds it.
#[derive(Clone, Serialize, Deserialize)]
struct StoredKey {
    id: String,
    /// The key in hex.
    key: String,
    made_at: u64,
}

impl StoredKey {
    fn new(now: u64) -> std::io::Result<StoredKey> {
        let mut key = [0u8; KEY_BYTES];
        let mut id = [0u8; KEY_ID_BYTES];
        getrandom::fill(&mut key).map_err(std::io::Error::other)?;
        getrandom::fill(&mut id).map_err(std::io::Error::other)?;
        Ok(StoredKey {
            id: hex(&id),
            key: hex(&key),
            made_at: now,
        })
    }

    fn key(&self) -> Option<Key> {
        let bytes = unhex(&self.key).filter(|bytes| bytes.len() == KEY_BYTES)?;
        Some(Key {
            id: self.id.clone(),
            bytes,
        })
    }
}

/// The key file: the oldest key first, and the newest, which signs, last.
#[derive(Serialize, Deserialize)]
struct KeyFile {
    v: u32,
    keys: Vec<StoredKey>,
}

/// A key that signs. It has no `Debug` form, so it cannot be logged by accident.
pub(crate) struct Key {
    id: String,
    bytes: Vec<u8>,
}

impl Key {
    /// The tag of `bytes` at `binding`.
    pub(crate) fn tag(&self, binding: &Binding<'_>, bytes: &[u8]) -> Tag {
        Tag {
            key_id: self.id.clone(),
            mac: mac(&self.bytes, &binding.message(bytes)),
        }
    }
}

/// Every key the key file holds, for checking tags.
pub(crate) struct ScopeKeys(Vec<Key>);

impl ScopeKeys {
    /// The keys in `dir`. None when the file is missing, is a link or cannot be read: nothing
    /// verifies then.
    pub(crate) fn read(dir: &Path) -> ScopeKeys {
        let keys = match load(dir) {
            Ok(file) => file.map(|file| file.keys).unwrap_or_default(),
            Err(error) => {
                tracing::warn!(%error, "the scope store's key file could not be read");
                Vec::new()
            }
        };
        ScopeKeys(keys.iter().filter_map(StoredKey::key).collect())
    }

    /// Whether `tag` is one of these keys' tag of `bytes` at `binding`.
    pub(crate) fn verifies(&self, binding: &Binding<'_>, bytes: &[u8], tag: &Tag) -> bool {
        let message = binding.message(bytes);
        self.0
            .iter()
            .filter(|key| key.id == tag.key_id)
            .any(|key| same(&mac(&key.bytes, &message), &tag.mac))
    }
}

/// The key that signs at `now` (Unix milliseconds): the newest in `dir`, or a new one when there
/// is none, or when the newest is past [`ROTATE_AFTER_MS`]. An error leaves nothing signed.
pub(crate) fn signing_key(dir: &Path, now: u64) -> std::io::Result<Key> {
    let _guard = KEY_FILE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut keys = match load(dir) {
        Ok(file) => file.map(|file| file.keys).unwrap_or_default(),
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
            tracing::warn!(%error, "the scope store's key file is damaged; a new key is made");
            std::fs::rename(dir.join(KEY_FILE), dir.join(DAMAGED_FILE))?;
            Vec::new()
        }
        Err(error) => return Err(error),
    };
    let current = keys
        .last()
        .filter(|newest| now.saturating_sub(newest.made_at) <= ROTATE_AFTER_MS)
        .and_then(StoredKey::key);
    if let Some(current) = current {
        return Ok(current);
    }
    let fresh = StoredKey::new(now)?;
    let key = fresh
        .key()
        .ok_or_else(|| std::io::Error::other("the new key could not be read back"))?;
    keys.push(fresh);
    save(
        dir,
        &KeyFile {
            v: FORMAT_VERSION,
            keys,
        },
    )?;
    Ok(key)
}

/// The key file in `dir`, `None` when there is none. One that is not in this format is an
/// `InvalidData` error.
fn load(dir: &Path) -> std::io::Result<Option<KeyFile>> {
    let path = dir.join(KEY_FILE);
    refuse_link(dir)?;
    refuse_link(&path)?;
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    // The parse error names a line and column, never the text.
    let damaged = || std::io::Error::new(std::io::ErrorKind::InvalidData, "not a key file");
    let file: KeyFile = serde_json::from_str(&text).map_err(|_| damaged())?;
    if file.v != FORMAT_VERSION || file.keys.iter().any(|key| key.key().is_none()) {
        return Err(damaged());
    }
    Ok(Some(file))
}

/// Writes the key file whole beside its name and renames it into place, readable by the user
/// alone.
fn save(dir: &Path, file: &KeyFile) -> std::io::Result<()> {
    refuse_link(dir)?;
    make_private_dir(dir)?;
    refuse_link(dir)?;
    let bytes = serde_json::to_vec(file).map_err(std::io::Error::other)?;
    let tmp = dir.join(format!("{KEY_FILE}.tmp"));
    match std::fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut options = std::fs::OpenOptions::new();
    // A new file only: a link planted under the name is never written through.
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut out = options.open(&tmp)?;
    std::io::Write::write_all(&mut out, &bytes)?;
    out.sync_all()?;
    drop(out);
    std::fs::rename(&tmp, dir.join(KEY_FILE))
}

/// Makes `dir`, open to the user alone on Unix (on Windows it takes the profile's own rights).
fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

/// HMAC-SHA256 of `message` under `key` (at most one block long), cut to [`MAC_BYTES`], in hex.
fn mac(key: &[u8], message: &[u8]) -> String {
    let pad = |fill: u8| {
        let mut block = [fill; BLOCK_BYTES];
        for (slot, byte) in block.iter_mut().zip(key) {
            *slot ^= byte;
        }
        block
    };
    let mut inner = Sha256::new();
    inner.update(pad(0x36));
    inner.update(message);
    let mut outer = Sha256::new();
    outer.update(pad(0x5c));
    outer.update(inner.finalize());
    let digest = outer.finalize();
    hex(&digest[..MAC_BYTES])
}

/// Whether two hashes are the same, in a time that does not say where they differ.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0, |difference, (a, b)| difference | (a ^ b))
            == 0
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(text.get(at..at + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HERE: Binding<'static> = Binding {
        session: "s",
        agent: "root",
        entry: "7",
    };

    #[test]
    fn the_hash_is_hmac_sha256() {
        // RFC 4231, test cases 1 and 2, cut to 128 bits.
        assert_eq!(
            mac(&[0x0b; 20], b"Hi There"),
            "b0344c61d8db38535ca8afceaf0bf12b"
        );
        assert_eq!(
            mac(b"Jefe", b"what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c7"
        );
    }

    #[test]
    fn the_keys_folder_is_the_data_folders() {
        assert_eq!(
            keys_dir_for(Path::new("data/sessions/abc.scopes")),
            Path::new("data/keys")
        );
        assert_eq!(
            keys_dir_for(Path::new("elsewhere/abc.scopes")),
            Path::new("elsewhere/keys")
        );
    }

    #[test]
    fn a_tag_holds_for_its_bytes_and_its_place_only() {
        let dir = tempfile::tempdir().unwrap();
        let tag = signing_key(dir.path(), 1).unwrap().tag(&HERE, b"text");
        let keys = ScopeKeys::read(dir.path());
        assert!(keys.verifies(&HERE, b"text", &tag));
        assert!(!keys.verifies(&HERE, b"texT", &tag));
        for elsewhere in [
            Binding {
                session: "t",
                ..HERE
            },
            Binding {
                agent: "agent-t1",
                ..HERE
            },
            Binding { entry: "8", ..HERE },
            // The parts cannot be moved into one another.
            Binding {
                session: "sroot",
                agent: "",
                ..HERE
            },
        ] {
            assert!(!keys.verifies(&elsewhere, b"text", &tag), "{elsewhere:?}");
        }
    }

    #[test]
    fn a_rotated_out_key_still_verifies_and_the_new_one_signs() {
        let dir = tempfile::tempdir().unwrap();
        let old = signing_key(dir.path(), 1_000).unwrap().tag(&HERE, b"x");
        // Not old enough yet, and a clock set back does not rotate.
        for now in [0, 1_000 + ROTATE_AFTER_MS] {
            let same_key = signing_key(dir.path(), now).unwrap().tag(&HERE, b"x");
            assert_eq!(same_key, old);
        }
        let new = signing_key(dir.path(), 1_001 + ROTATE_AFTER_MS)
            .unwrap()
            .tag(&HERE, b"x");
        assert_ne!(new, old);
        let keys = ScopeKeys::read(dir.path());
        assert!(keys.verifies(&HERE, b"x", &old));
        assert!(keys.verifies(&HERE, b"x", &new));
    }

    #[test]
    fn a_missing_or_damaged_key_file_makes_a_new_key_and_the_old_tags_fail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(KEY_FILE);
        let lost = signing_key(dir.path(), 1).unwrap().tag(&HERE, b"x");
        std::fs::remove_file(&path).unwrap();
        assert!(!ScopeKeys::read(dir.path()).verifies(&HERE, b"x", &lost));
        let second = signing_key(dir.path(), 1).unwrap().tag(&HERE, b"x");
        assert!(!ScopeKeys::read(dir.path()).verifies(&HERE, b"x", &lost));
        std::fs::write(&path, "{").unwrap();
        assert!(!ScopeKeys::read(dir.path()).verifies(&HERE, b"x", &second));
        let third = signing_key(dir.path(), 1).unwrap().tag(&HERE, b"x");
        let keys = ScopeKeys::read(dir.path());
        assert!(keys.verifies(&HERE, b"x", &third) && !keys.verifies(&HERE, b"x", &second));
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_may_read_the_key_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let keys = dir.path().join(KEYS_DIR);
        signing_key(&keys, 1).unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&keys), mode(&keys.join(KEY_FILE))), (0o700, 0o600));
        // A linked key file is neither read nor written through.
        let other = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(keys.join(KEY_FILE), other.path().join(KEY_FILE)).unwrap();
        assert!(signing_key(other.path(), 1).is_err());
    }
}
