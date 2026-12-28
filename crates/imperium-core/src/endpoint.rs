use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use imperium_protocol::discovery::DaemonEndpoint;

/// The daemon's endpoint file. It is created readable only by the current user (on Unix,
/// mode 0600; on Windows the per-user data directory's ACL applies) and removed when dropped.
#[derive(Debug)]
pub struct EndpointFile {
    path: PathBuf,
}

impl EndpointFile {
    /// Writes the endpoint. On Unix it is written to a new file beside `path` (`O_EXCL`, so a
    /// link planted there is never followed or written through, mode 0600 from the first byte)
    /// and renamed over `path`, which replaces whatever is there, a link included, instead of
    /// writing through it.
    pub fn write(path: &Path, endpoint: &DaemonEndpoint) -> std::io::Result<Self> {
        let json = serde_json::to_vec_pretty(endpoint)?;
        write_private(path, &json)?;
        Ok(EndpointFile {
            path: path.to_path_buf(),
        })
    }
}

#[cfg(unix)]
pub(crate) fn write_private(path: &Path, json: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let name = path.file_name().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "no file name in the path")
    })?;
    let mut temporary = std::ffi::OsString::from(".");
    temporary.push(name);
    temporary.push(format!(".{}.tmp", std::process::id()));
    let temporary = path.with_file_name(temporary);
    // A leftover from a crash of a process with this id; a link there is removed, not followed.
    match std::fs::remove_file(&temporary) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let written = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(json)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

#[cfg(not(unix))]
pub(crate) fn write_private(path: &Path, json: &[u8]) -> std::io::Result<()> {
    // The per-user data directory's ACL applies.
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?;
    file.write_all(json)?;
    file.sync_all()
}

impl Drop for EndpointFile {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_file(&self.path) {
            tracing::warn!(path = %self.path.display(), %error, "could not remove endpoint file");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_exists_while_held_and_is_removed_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.json");
        let endpoint = DaemonEndpoint {
            url: "ws://127.0.0.1:1/rpc".into(),
            token: "t".into(),
            pid: 42,
            socket: None,
            protocol: imperium_protocol::PROTOCOL_VERSION,
        };

        let file = EndpointFile::write(&path, &endpoint).unwrap();
        let read: DaemonEndpoint = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(read, endpoint);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        drop(file);
        assert!(!path.exists());
    }

    /// A link left at the endpoint's path (by another user in a shared folder, or a crash) is
    /// replaced by the new file; what it pointed at is never written.
    #[cfg(unix)]
    #[test]
    fn a_leftover_link_is_replaced_and_its_target_is_not_written() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        std::fs::write(&target, b"untouched").unwrap();
        let path = dir.path().join("endpoint.json");
        std::os::unix::fs::symlink(&target, &path).unwrap();
        // A link planted where the temporary file would go is removed, not followed.
        let temporary = dir
            .path()
            .join(format!(".endpoint.json.{}.tmp", std::process::id()));
        std::os::unix::fs::symlink(&target, &temporary).unwrap();

        let endpoint = DaemonEndpoint {
            url: "ws://127.0.0.1:1/rpc".into(),
            token: "t".into(),
            pid: 42,
            socket: None,
            protocol: imperium_protocol::PROTOCOL_VERSION,
        };
        let file = EndpointFile::write(&path, &endpoint).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"untouched");
        let metadata = std::fs::symlink_metadata(&path).unwrap();
        assert!(metadata.is_file());
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        assert!(!temporary.exists());
        drop(file);
        assert!(!path.exists());
        assert_eq!(std::fs::read(&target).unwrap(), b"untouched");
    }
}
