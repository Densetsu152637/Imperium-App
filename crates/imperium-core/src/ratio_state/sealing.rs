//! Files sealed under the user's Ratio key. Each names the key it was sealed under, so a file
//! whose key is merely not at hand (the daemon started with another secret store, such as the
//! encrypted file while the keychain is locked) is told from one that is damaged: the first is an
//! error, and nothing may replace it; the second can be set aside.

use std::path::Path;

use imperium_config::SecretStore;
use imperium_engine::ratio::purpose_key;

use super::{KeyError, decode_hex};

/// What a sealed file holds.
pub(super) enum Sealed<T> {
    Missing,
    /// Changed since it was sealed, or sealed as something else.
    Damaged,
    Open {
        value: T,
        /// The whole file.
        text: String,
    },
}

/// Names the key `root` without telling anything of it.
pub(super) fn key_id(root: &[u8; 32]) -> String {
    let mut id = ::imperium_engine::ratio::lang::tape::hex(&purpose_key(root, "key-id"));
    id.truncate(16);
    id
}

/// The key of the secret store that `id` names.
fn key_named(secrets: &dyn SecretStore, id: &str) -> Result<Option<[u8; 32]>, KeyError> {
    for name in imperium_config::ratio_key_names() {
        let key = secrets.load(&name)?.and_then(|stored| decode_hex(&stored));
        if let Some(key) = key.filter(|key| key_id(key) == id) {
            return Ok(Some(key));
        }
    }
    Ok(None)
}

/// The text of a file that holds `plain`, sealed under `root` for `purpose` and `context`.
pub(super) fn seal(
    root: &[u8; 32],
    purpose: &str,
    context: &str,
    plain: &[u8],
) -> Result<String, KeyError> {
    let sealed = imperium_config::seal(&purpose_key(root, purpose), context, plain)?;
    Ok(format!("{} {sealed}", key_id(root)))
}

/// Reads what [`seal`] made; `parse` reads the plain bytes.
///
/// # Errors
///
/// When the file or the secret store cannot be read, or the store lacks the file's key
/// ([`KeyError::is_key_missing`]).
pub(super) fn read<T>(
    secrets: &dyn SecretStore,
    path: &Path,
    purpose: &str,
    context: &str,
    parse: impl FnOnce(&[u8]) -> Option<T>,
) -> Result<Sealed<T>, KeyError> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Sealed::Missing),
        Err(error) => return Err(KeyError::other(format!("{}: {error}", path.display()))),
    };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let Some((id, sealed)) = text
        .split_once(' ')
        .filter(|(id, _)| id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()))
    else {
        return Ok(Sealed::Damaged);
    };
    let Some(root) = key_named(secrets, id)? else {
        return Err(KeyError::key_missing());
    };
    let value = imperium_config::open_sealed(&purpose_key(&root, purpose), context, sealed)
        .and_then(|plain| parse(&plain));
    Ok(match value {
        Some(value) => Sealed::Open { value, text },
        None => Sealed::Damaged,
    })
}

/// Renames the file at `path`, if there is one, so another can take its place and nothing is lost.
pub(super) fn set_aside(path: &Path) -> Result<(), KeyError> {
    let failed = |error: std::io::Error| KeyError::other(format!("{}: {error}", path.display()));
    if !path.try_exists().map_err(failed)? {
        return Ok(());
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut n = 1u32;
    let aside = loop {
        let aside = path.with_file_name(format!("{name}.{n}.aside"));
        if !aside.try_exists().map_err(failed)? {
            break aside;
        }
        n += 1;
    };
    std::fs::rename(path, &aside).map_err(failed)?;
    tracing::warn!(file = %aside.display(), "set a sealed Ratio file aside");
    Ok(())
}
