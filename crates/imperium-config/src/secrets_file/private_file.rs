//! Reading and writing the private files the store keeps: owner-only, bounded and atomic.

use super::envelope::{KEY_LEN, fill_random};
use crate::secrets::SecretError;
use std::fs;
use std::io::Write as _;
use std::path::Path;
use zeroize::Zeroizing;

pub(super) const MAX_PRIVATE_FILE_LEN: usize = 4096;
pub(super) fn read_key_file(
    path: &Path,
    may_create: bool,
) -> Result<Zeroizing<[u8; KEY_LEN]>, SecretError> {
    match read_private_file(path)? {
        Some(bytes) => {
            let key: [u8; KEY_LEN] = bytes[..].try_into().map_err(|_| {
                file_error(format!(
                    "{} is not a valid key file (expected {KEY_LEN} bytes)",
                    path.display()
                ))
            })?;
            Ok(Zeroizing::new(key))
        }
        None if !may_create => Err(file_error(format!(
            "the key file {} is missing, so the existing secrets cannot be decrypted; restore it from a backup",
            path.display()
        ))),
        None => {
            let mut key = Zeroizing::new([0u8; KEY_LEN]);
            fill_random(&mut key[..])?;
            if let Some(parent) = path.parent() {
                create_private_dir(parent)?;
            }
            match open_private(path) {
                Ok(mut file) => {
                    file.write_all(&key[..])
                        .and_then(|()| file.sync_all())
                        .map_err(|e| io_error("write", path, &e))?;
                    Ok(key)
                }
                // Another process made it first; use theirs.
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    read_key_file(path, false)
                }
                Err(error) => Err(io_error("create", path, &error)),
            }
        }
    }
}

/// Reads a small file that must be private: not a symbolic link, a regular file, and (on Unix)
/// unreadable by other users, judged on the opened handle rather than the path so it cannot be
/// swapped in between. `None` when it does not exist.
pub(super) fn read_private_file(path: &Path) -> Result<Option<Zeroizing<Vec<u8>>>, SecretError> {
    use std::io::Read as _;
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(file_error(format!(
                "{} is a symbolic link; refusing to follow it",
                path.display()
            )));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error("inspect", path, &error)),
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Fails rather than follows a symbolic link swapped in after the check above.
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error("read", path, &error)),
    };
    let meta = file
        .metadata()
        .map_err(|error| io_error("inspect", path, &error))?;
    if !meta.is_file() {
        return Err(file_error(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    check_private(path, &meta)?;
    let mut bytes = Zeroizing::new(Vec::new());
    (&mut file)
        .take(MAX_PRIVATE_FILE_LEN as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| io_error("read", path, &error))?;
    if bytes.len() > MAX_PRIVATE_FILE_LEN {
        return Err(file_error(format!(
            "{} is larger than {MAX_PRIVATE_FILE_LEN} bytes, which a key or passphrase file never is",
            path.display()
        )));
    }
    Ok(Some(bytes))
}

/// Refuses a file other users can read (like ssh does for private keys). Windows has no mode
/// bits; there the file inherits the per-user profile folder's access list (see the docs for
/// shared `IMPERIUM_HOME` folders).
#[cfg(unix)]
pub(super) fn check_private(path: &Path, meta: &fs::Metadata) -> Result<(), SecretError> {
    use std::os::unix::fs::PermissionsExt;
    let mode = meta.permissions().mode();
    if mode & 0o077 != 0 {
        return Err(file_error(format!(
            "{} has mode {:o}, so other users could read it; run `chmod 600` on it",
            path.display(),
            mode & 0o777
        )));
    }
    Ok(())
}

#[cfg(not(unix))]
pub(super) fn check_private(_path: &Path, _meta: &fs::Metadata) -> Result<(), SecretError> {
    Ok(())
}

/// Creates a new file only its owner can read (mode `0600` on Unix), failing if the path
/// exists, symbolic links included.
pub(super) fn open_private(path: &Path) -> std::io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// Replaces `path` with `bytes` through a new, randomly named, owner-only temporary file, and
/// syncs the folder so the rename survives a crash.
pub(crate) fn write_private_atomically(path: &Path, bytes: &[u8]) -> Result<(), SecretError> {
    let mut suffix = [0u8; 8];
    fill_random(&mut suffix)?;
    let suffix: String = suffix.iter().map(|byte| format!("{byte:02x}")).collect();
    let temp = path.with_extension(format!("{suffix}.tmp"));
    let write = || -> std::io::Result<()> {
        let mut file = open_private(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)?;
        #[cfg(unix)]
        {
            if let Some(parent) = path.parent() {
                fs::File::open(parent)?.sync_all()?;
            }
        }
        Ok(())
    };
    write().map_err(|error| {
        let _ = fs::remove_file(&temp);
        io_error("write", path, &error)
    })
}

/// Creates the folder (and parents) owner-only on Unix when it does not exist yet.
pub(crate) fn create_private_dir(path: &Path) -> Result<(), SecretError> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(path)
        .map_err(|error| io_error("create", path, &error))
}

pub(crate) fn file_error(message: impl Into<String>) -> SecretError {
    SecretError::File(message.into())
}

pub(super) fn io_error(action: &str, path: &Path, error: &std::io::Error) -> SecretError {
    file_error(format!("could not {action} {}: {error}", path.display()))
}
