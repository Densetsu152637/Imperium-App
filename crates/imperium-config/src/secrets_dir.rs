//! The read-only directory secret store, for a server: the secret named `x` is the file
//! `<directory>/x`, as Docker secrets are mounted at `/run/secrets` (see
//! docs/10-configuration.md#directory-secrets).
//!
//! The store only reads. Writing or deleting a secret fails with [`SecretError::ReadOnly`], which
//! names the secret and says to add the file to the stack's secrets; nothing is written to the
//! folder, the keychain, the encrypted file or the data folder, and there is no fallback to any of
//! them: a name with no file is "not stored". Errors and logs name the secret, never its content
//! (and the folder is never listed into a log).

use std::collections::HashSet;
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::secrets::{Sealed, SecretError, SecretName, SecretStore, Unguarded};

/// The largest secret file read: 64 KiB.
pub const MAX_SECRET_FILE_BYTES: u64 = 64 * 1024;

/// A folder of plain files, one per secret, read at each load (so replacing a file and restarting
/// the stack is enough).
pub struct DirectorySecrets {
    dir: PathBuf,
    /// Names already warned about for loose permissions, so the warning appears once.
    warned: Mutex<HashSet<String>>,
}

impl fmt::Debug for DirectorySecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirectorySecrets")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

impl DirectorySecrets {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        DirectorySecrets {
            dir: dir.into(),
            warned: Mutex::new(HashSet::new()),
        }
    }

    /// The folder the secrets are read from.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The file a secret is read from.
    fn path_of(&self, name: &SecretName) -> PathBuf {
        // A `SecretName` is 1 to 64 of `a-z0-9._-` starting with a letter or digit, so it cannot
        // hold a separator or `..`: the join cannot leave the folder.
        self.dir.join(name.as_str())
    }

    fn unusable(name: &SecretName, reason: impl Into<String>) -> SecretError {
        SecretError::Unusable {
            name: name.to_string(),
            reason: reason.into(),
        }
    }

    /// Opens the file of `name` without following a link and without blocking on a FIFO.
    /// `Ok(None)` when there is no such file.
    #[cfg(unix)]
    fn open(&self, name: &SecretName) -> Result<Option<std::fs::File>, SecretError> {
        use std::os::unix::fs::OpenOptionsExt;
        let opened = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(self.path_of(name));
        match opened {
            Ok(file) => Ok(Some(file)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) if error.raw_os_error() == Some(libc::ELOOP) => {
                Err(Self::unusable(name, "it is a symbolic link"))
            }
            Err(error) => Err(Self::unusable(
                name,
                format!("it could not be opened ({})", error.kind()),
            )),
        }
    }

    /// One open, no check first: `FILE_FLAG_OPEN_REPARSE_POINT` opens a symbolic link or a
    /// junction itself instead of following it, and [`DirectorySecrets::read`] then refuses the
    /// handle when it is one (a check before the open could be swapped for a link in between).
    #[cfg(windows)]
    fn open(&self, name: &SecretName) -> Result<Option<std::fs::File>, SecretError> {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        let opened = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.path_of(name));
        match opened {
            Ok(file) => Ok(Some(file)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Self::unusable(
                name,
                format!("it could not be opened ({})", error.kind()),
            )),
        }
    }

    #[cfg(not(any(unix, windows)))]
    fn open(&self, name: &SecretName) -> Result<Option<std::fs::File>, SecretError> {
        match std::fs::File::open(self.path_of(name)) {
            Ok(file) => Ok(Some(file)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Self::unusable(
                name,
                format!("it could not be opened ({})", error.kind()),
            )),
        }
    }

    /// Reads the secret: `Ok(None)` when no file has its name; an error naming the secret when
    /// the file is a link or not a regular file, over 64 KiB, not UTF-8 or unreadable. One
    /// trailing newline is removed.
    pub fn read(&self, name: &SecretName) -> Result<Option<String>, SecretError> {
        if cfg!(windows) && is_reserved_device_name(name.as_str()) {
            return Err(Self::unusable(
                name,
                "its name is a reserved device name on Windows",
            ));
        }
        let Some(file) = self.open(name)? else {
            return Ok(None);
        };
        let meta = file.metadata().map_err(|error| {
            Self::unusable(name, format!("it could not be read ({})", error.kind()))
        })?;
        // A link or junction opened as itself (Windows); on Unix `O_NOFOLLOW` never yields one.
        if meta.file_type().is_symlink() {
            return Err(Self::unusable(name, "it is a symbolic link"));
        }
        if !meta.is_file() {
            return Err(Self::unusable(name, "it is not a regular file"));
        }
        if meta.len() > MAX_SECRET_FILE_BYTES {
            return Err(Self::unusable(name, "it is larger than 64 KiB"));
        }
        self.warn_if_loose(name, &meta);
        let mut bytes = Vec::new();
        // One byte past the cap catches a file that grew after the check.
        file.take(MAX_SECRET_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| {
                Self::unusable(name, format!("it could not be read ({})", error.kind()))
            })?;
        if bytes.len() as u64 > MAX_SECRET_FILE_BYTES {
            return Err(Self::unusable(name, "it is larger than 64 KiB"));
        }
        let mut text =
            String::from_utf8(bytes).map_err(|_| Self::unusable(name, "it is not UTF-8 text"))?;
        if text.ends_with('\n') {
            text.pop();
            if text.ends_with('\r') {
                text.pop();
            }
        }
        // An empty file holds no secret.
        Ok((!text.is_empty()).then_some(text))
    }

    /// Warns, once per secret, when another user could read the file (it should be `0400` or
    /// `0600` for the daemon's user). Names the secret only.
    #[cfg(unix)]
    fn warn_if_loose(&self, name: &SecretName, meta: &std::fs::Metadata) {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode();
        if mode & 0o077 == 0 {
            return;
        }
        let first = self
            .warned
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(name.to_string());
        if first {
            tracing::warn!(
                secret = %name,
                mode = format_args!("{:o}", mode & 0o777),
                "a secret file is accessible to other users on the host; make it readable by the daemon's user only (chmod 400)"
            );
        }
    }

    #[cfg(not(unix))]
    fn warn_if_loose(&self, _: &SecretName, _: &std::fs::Metadata) {
        let _ = &self.warned;
    }
}

/// Whether `name` is a Windows device name (`con`, `nul`, `prn`, `aux`, `com1`-`com9`,
/// `lpt1`-`lpt9`), alone or with an extension: opening it would reach a device, not a file.
fn is_reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_lowercase();
    matches!(stem.as_str(), "con" | "nul" | "prn" | "aux")
        || (stem.len() == 4
            && (stem.starts_with("com") || stem.starts_with("lpt"))
            && matches!(stem.as_bytes()[3], b'1'..=b'9'))
}

impl Sealed for DirectorySecrets {}

impl SecretStore for DirectorySecrets {
    fn read_only(&self) -> bool {
        true
    }

    fn kept_inside(&self, folder: &std::path::Path) -> bool {
        self.dir.starts_with(folder)
    }

    fn stored_names(&self) -> Result<Option<Vec<SecretName>>, SecretError> {
        let unlisted = |error: std::io::Error| SecretError::Unusable {
            name: self.dir.display().to_string(),
            reason: format!("the folder could not be listed ({})", error.kind()),
        };
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Some(Vec::new()));
            }
            Err(error) => return Err(unlisted(error)),
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(unlisted)?;
            // A link or a folder is never read as a secret, and neither is a file whose name no
            // secret can have.
            if entry.file_type().map_err(unlisted)?.is_file()
                && let Some(name) = entry.file_name().to_str().and_then(SecretName::stored)
            {
                names.push(name);
            }
        }
        Ok(Some(names))
    }

    fn load_raw(&self, name: &SecretName, _: &Unguarded) -> Result<Option<String>, SecretError> {
        self.read(name)
    }

    fn store_raw(&self, name: &SecretName, _: &str, _: &Unguarded) -> Result<(), SecretError> {
        Err(SecretError::ReadOnly(name.to_string()))
    }

    fn delete_raw(&self, name: &SecretName, _: &Unguarded) -> Result<bool, SecretError> {
        Err(SecretError::ReadOnly(name.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(text: &str) -> SecretName {
        text.parse().unwrap()
    }

    fn store_with(files: &[(&str, &[u8])]) -> (tempfile::TempDir, DirectorySecrets) {
        let dir = tempfile::tempdir().unwrap();
        for (file, bytes) in files {
            std::fs::write(dir.path().join(file), bytes).unwrap();
        }
        let store = DirectorySecrets::new(dir.path());
        (dir, store)
    }

    #[test]
    fn it_lists_the_files_a_secret_can_be_read_from() {
        let (dir, store) = store_with(&[("one", b"1"), ("imperium.cloud", b"2"), ("Not-A", b"3")]);
        std::fs::create_dir(dir.path().join("folder")).unwrap();
        let mut names: Vec<String> = store
            .stored_names()
            .unwrap()
            .unwrap()
            .iter()
            .map(ToString::to_string)
            .collect();
        names.sort();
        assert_eq!(names, ["imperium.cloud", "one"]);
        let missing = DirectorySecrets::new(dir.path().join("missing"));
        assert_eq!(missing.stored_names().unwrap(), Some(Vec::new()));
    }

    /// Every file under `dir`, with its bytes, for before and after comparisons.
    fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
        let mut found: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    std::fs::read(entry.path()).unwrap_or_default(),
                )
            })
            .collect();
        found.sort();
        found
    }

    #[test]
    fn a_secret_is_the_file_with_its_name_and_loses_one_trailing_newline() {
        let (_dir, store) = store_with(&[
            ("plain", b"sk-1"),
            ("newline", b"sk-2\n"),
            ("two", b"sk-3\n\n"),
            ("crlf", b"sk-4\r\n"),
            ("blank", b"\n"),
        ]);
        assert_eq!(store.load(&name("plain")).unwrap().as_deref(), Some("sk-1"));
        assert_eq!(
            store.load(&name("newline")).unwrap().as_deref(),
            Some("sk-2")
        );
        assert_eq!(store.load(&name("two")).unwrap().as_deref(), Some("sk-3\n"));
        assert_eq!(store.load(&name("crlf")).unwrap().as_deref(), Some("sk-4"));
        assert_eq!(store.load(&name("blank")).unwrap(), None);
        assert_eq!(store.load(&name("missing")).unwrap(), None);
    }

    #[test]
    fn a_missing_folder_stores_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = DirectorySecrets::new(dir.path().join("no-such-folder"));
        assert_eq!(store.load(&name("anything")).unwrap(), None);
    }

    #[test]
    fn the_file_is_read_at_each_load() {
        let (dir, store) = store_with(&[("key", b"one")]);
        assert_eq!(store.load(&name("key")).unwrap().as_deref(), Some("one"));
        std::fs::write(dir.path().join("key"), b"two").unwrap();
        assert_eq!(store.load(&name("key")).unwrap().as_deref(), Some("two"));
    }

    #[test]
    fn a_file_over_64_kib_is_refused_and_exactly_64_kib_is_read() {
        let (_dir, store) = store_with(&[
            ("big", &vec![b'x'; 64 * 1024 + 1]),
            ("edge", &vec![b'y'; 64 * 1024]),
        ]);
        let error = store.load(&name("big")).unwrap_err();
        assert!(error.to_string().contains("`big`"), "{error}");
        assert!(error.to_string().contains("64 KiB"), "{error}");
        assert!(!error.to_string().contains("xxxx"), "{error}");
        assert_eq!(store.load(&name("edge")).unwrap().unwrap().len(), 64 * 1024);
    }

    #[test]
    fn a_file_that_is_not_text_is_refused_without_its_content() {
        let (_dir, store) = store_with(&[("bin", &[0xff, 0xfe, 0x00, 0x41])]);
        let error = store.load(&name("bin")).unwrap_err();
        assert!(matches!(error, SecretError::Unusable { .. }), "{error}");
    }

    #[test]
    fn a_name_that_could_leave_the_folder_is_not_a_name() {
        for bad in ["a/b", "../x", "..", ".", "a\\b", "/etc/passwd", ".hidden"] {
            assert!(
                matches!(bad.parse::<SecretName>(), Err(SecretError::InvalidName(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn reserved_windows_device_names_are_recognised() {
        for reserved in [
            "con", "nul", "prn", "aux", "com1", "lpt9", "con.txt", "nul.key", "com3.x.y",
        ] {
            assert!(is_reserved_device_name(reserved), "{reserved}");
        }
        for fine in [
            "console",
            "com0",
            "com10",
            "lpt",
            "api-key",
            "x.con",
            "auxiliary",
        ] {
            assert!(!is_reserved_device_name(fine), "{fine}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_refuses_reserved_names_links_and_junctions_even_when_swapped_in() {
        let (dir, store) = store_with(&[("real", b"the-real-secret"), ("key", b"first")]);
        // A reserved name is refused before any open (it would reach a device).
        for reserved in ["con", "nul", "com1", "aux.txt"] {
            let error = store.load(&name(reserved)).unwrap_err();
            assert!(
                error.to_string().contains("reserved"),
                "{reserved}: {error}"
            );
        }
        assert_eq!(store.load(&name("key")).unwrap().as_deref(), Some("first"));

        // A junction swapped in for the file after the store was made.
        let target = dir.path().join("target-dir");
        std::fs::create_dir(&target).unwrap();
        std::fs::remove_file(dir.path().join("key")).unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(dir.path().join("key"))
            .arg(&target)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let error = store.load(&name("key")).unwrap_err();
        assert!(matches!(error, SecretError::Unusable { .. }), "{error}");

        // A symbolic link swapped in (needs the privilege to make one; skipped without it).
        std::fs::remove_dir(dir.path().join("key")).unwrap();
        if std::os::windows::fs::symlink_file(dir.path().join("real"), dir.path().join("key"))
            .is_ok()
        {
            let error = store.load(&name("key")).unwrap_err();
            assert!(error.to_string().contains("symbolic link"), "{error}");
            assert!(!error.to_string().contains("the-real-secret"), "{error}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_symbolic_link_is_refused_even_to_a_readable_file() {
        let (dir, store) = store_with(&[("real", b"the-real-secret")]);
        std::os::unix::fs::symlink(dir.path().join("real"), dir.path().join("link")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("nowhere"), dir.path().join("dangling"))
            .unwrap();
        for linked in ["link", "dangling"] {
            let error = store.load(&name(linked)).unwrap_err();
            assert!(error.to_string().contains("symbolic link"), "{error}");
            assert!(!error.to_string().contains("the-real-secret"), "{error}");
        }
        assert_eq!(
            store.load(&name("real")).unwrap().as_deref(),
            Some("the-real-secret")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_and_a_folder_are_refused_without_blocking() {
        let (dir, store) = store_with(&[]);
        // The workspace forbids `unsafe`, so the FIFO is made by the `mkfifo` command.
        let made = std::process::Command::new("mkfifo")
            .arg(dir.path().join("pipe"))
            .status()
            .expect("mkfifo runs");
        assert!(made.success());
        std::fs::create_dir(dir.path().join("folder")).unwrap();
        for special in ["pipe", "folder"] {
            let error = store.load(&name(special)).unwrap_err();
            assert!(
                error.to_string().contains("not a regular file"),
                "{special}: {error}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_secret_file_open_to_others_still_loads() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, store) = store_with(&[("loose", b"v")]);
        std::fs::set_permissions(
            dir.path().join("loose"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        // The warning names the secret and is logged once; the value still loads.
        assert_eq!(store.load(&name("loose")).unwrap().as_deref(), Some("v"));
        assert_eq!(store.load(&name("loose")).unwrap().as_deref(), Some("v"));
        assert_eq!(store.warned.lock().unwrap().len(), 1);
    }

    #[test]
    fn writes_and_deletes_are_refused_and_change_nothing() {
        let (dir, store) = store_with(&[("kept", b"value\n")]);
        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::write(elsewhere.path().join("secrets.enc"), b"enc").unwrap();
        let before = (snapshot(dir.path()), snapshot(elsewhere.path()));

        for target in ["kept", "new-one"] {
            let target = name(target);
            let stored = store.store(&target, "new-value").unwrap_err();
            assert!(matches!(stored, SecretError::ReadOnly(_)), "{stored}");
            assert!(stored.to_string().contains(target.as_str()), "{stored}");
            assert!(!stored.to_string().contains("new-value"), "{stored}");
            let deleted = store.delete(&target).unwrap_err();
            assert!(matches!(deleted, SecretError::ReadOnly(_)), "{deleted}");
        }
        // Empty values and Imperium's own names are refused, never written.
        assert!(store.store(&name("kept"), "").is_err());
        assert!(
            store
                .store(&SecretName::internal("imperium.ratio.key.s1"), "k")
                .is_err()
        );
        assert_eq!(before, (snapshot(dir.path()), snapshot(elsewhere.path())));
    }

    #[test]
    fn the_debug_text_names_the_folder_and_no_secret() {
        let (_dir, store) = store_with(&[("key", b"sentinel-value")]);
        store.load(&name("key")).unwrap();
        assert!(!format!("{store:?}").contains("sentinel-value"));
    }
}
