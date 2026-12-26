//! The folder of bundles (`<data>/exports/`): what may be in it, for how long, and reading one
//! back in parts.
//!
//! `written.json` there records the bundles this daemon wrote. Only those can be read or removed
//! by name, so a file someone else puts in the folder is never served.

use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use imperium_protocol::methods::{BUNDLE_CHUNK_BYTES, BundleFile, SessionBundleReadResult};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::{BundleError, Limits};

const EXTENSION: &str = ".imperium-session";
const PARTIAL: &str = ".partial";
const RECORD: &str = "written.json";

/// A bundle this daemon wrote.
#[derive(Debug, Serialize, Deserialize)]
struct Written {
    name: String,
    size: u64,
    sha256: String,
}

#[derive(Debug)]
pub(super) struct Exports {
    folder: PathBuf,
    limits: Limits,
}

/// A file being written, deleted when it is dropped before it was given its name.
#[derive(Debug)]
pub(super) struct Partial(PathBuf);

impl Partial {
    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        // Already renamed when it was finished.
        let _ = std::fs::remove_file(&self.0);
    }
}

impl Exports {
    pub(super) fn new(data_dir: &Path, limits: Limits) -> Self {
        Exports {
            folder: data_dir.join("exports"),
            limits,
        }
    }

    pub(super) fn limits(&self) -> Limits {
        self.limits
    }

    /// Deletes the bundles written more than a day before `now` and every partial file: whoever
    /// calls this holds the lock that writing one takes.
    pub(super) fn sweep(&self, now: SystemTime) -> std::io::Result<()> {
        for (name, metadata) in self.files()? {
            let old = metadata.modified().is_ok_and(|written| {
                now.duration_since(written)
                    .is_ok_and(|age| age > self.limits.keep)
            });
            if name.ends_with(PARTIAL) || (name.ends_with(EXTENSION) && old) {
                std::fs::remove_file(self.folder.join(&name))?;
            }
        }
        let mut written = self.written();
        let before = written.len();
        written.retain(|bundle| self.folder.join(&bundle.name).exists());
        if written.len() != before {
            self.record(&written)?;
        }
        Ok(())
    }

    /// Fails when a bundle of `entries` files and `size` bytes, before compression, is too large
    /// or finds no place. Nothing is written yet, so its compressed size is not known and `size`
    /// stands for it.
    pub(super) fn admit(&self, entries: usize, size: u64) -> Result<(), BundleError> {
        let limits = self.limits;
        if entries > limits.bundle_entries {
            return Err(BundleError::TooManyEntries(entries, limits.bundle_entries));
        }
        if size > limits.bundle_bytes {
            return Err(BundleError::TooLarge(
                "the session".into(),
                limits.bundle_bytes,
            ));
        }
        let held: Vec<(String, std::fs::Metadata)> = self
            .files()?
            .into_iter()
            .filter(|(name, _)| name != RECORD)
            .collect();
        let bytes: u64 = held.iter().map(|(_, metadata)| metadata.len()).sum();
        if held.len() >= limits.folder_files || bytes.saturating_add(size) > limits.folder_bytes {
            let names: Vec<String> = self.written().into_iter().map(|file| file.name).collect();
            return Err(BundleError::FolderFull {
                files: held.len(),
                bytes,
                max_files: limits.folder_files,
                max_bytes: limits.folder_bytes,
                names: names.join(", "),
            });
        }
        Ok(())
    }

    /// An empty file, readable by this user only, to write the bundle to, and the name it is to
    /// have: `stem`'s, with a number when that is taken.
    pub(super) fn start(&self, stem: &str) -> Result<(Partial, String), BundleError> {
        std::fs::create_dir_all(&self.folder)?;
        // No device name (`con`) can be the start of the name.
        let stem = if super::artefacts::portable(stem) {
            stem.to_string()
        } else {
            format!("session-{stem}")
        };
        let name = (1..)
            .map(|number| match number {
                1 => format!("{stem}{EXTENSION}"),
                _ => format!("{stem}-{number}{EXTENSION}"),
            })
            .find(|name| !self.folder.join(name).exists())
            .ok_or(BundleError::NoBundle)?;
        let partial = self.folder.join(format!("{name}{PARTIAL}"));
        let mut options = File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(&partial)?;
        let partial = Partial(partial);
        #[cfg(windows)]
        imperium_ipc::restrict_to_current_user(partial.path())?;
        Ok((partial, name))
    }

    /// Gives the finished file its name and records it.
    pub(super) fn finish(&self, partial: Partial, name: String) -> Result<BundleFile, BundleError> {
        let mut digest = Hashing(Sha256::new());
        let size = std::io::copy(&mut File::open(partial.path())?, &mut digest)?;
        let sha256 = imperium_api::encoding::hex(&digest.0.finalize());
        let path = self.folder.join(&name);
        let mut written = self.written();
        written.retain(|bundle| bundle.name != name);
        written.push(Written {
            name: name.clone(),
            size,
            sha256: sha256.clone(),
        });
        // Recorded first: a record without its file is dropped by the next sweep, while a file
        // without its record could not be removed.
        self.record(&written)?;
        std::fs::rename(partial.path(), &path)?;
        Ok(BundleFile {
            name,
            path: path.display().to_string(),
            size,
            sha256,
        })
    }

    /// `len` bytes of the bundle `name` from `offset`.
    pub(super) fn read(
        &self,
        name: &str,
        offset: u64,
        len: u64,
    ) -> Result<SessionBundleReadResult, BundleError> {
        if !(1..=BUNDLE_CHUNK_BYTES).contains(&len) {
            return Err(BundleError::ChunkSize);
        }
        let path = self.bundle(name)?;
        let mut file = File::open(path)?;
        let size = file.metadata()?.len();
        let mut bytes = Vec::new();
        if offset < size {
            file.seek(SeekFrom::Start(offset))?;
            file.take(len).read_to_end(&mut bytes)?;
        }
        Ok(SessionBundleReadResult {
            data: STANDARD.encode(&bytes),
            size,
        })
    }

    pub(super) fn remove(&self, name: &str) -> Result<(), BundleError> {
        std::fs::remove_file(self.bundle(name)?)?;
        let mut written = self.written();
        written.retain(|bundle| bundle.name != name);
        self.record(&written)?;
        Ok(())
    }

    /// Where the bundle `name` is, when this daemon wrote it and it is still a plain file.
    fn bundle(&self, name: &str) -> Result<PathBuf, BundleError> {
        // The record holds names this daemon made, but it is a file like any other: a name that
        // reaches out of the folder is refused whatever the record says.
        let plain = !name.contains(['/', '\\', ':']) && !name.contains("..");
        let written = plain && self.written().iter().any(|bundle| bundle.name == name);
        let path = self.folder.join(name);
        if !written || !std::fs::symlink_metadata(&path).is_ok_and(|found| found.is_file()) {
            return Err(BundleError::NoBundle);
        }
        Ok(path)
    }

    /// The plain files in the folder.
    fn files(&self) -> std::io::Result<Vec<(String, std::fs::Metadata)>> {
        let entries = match std::fs::read_dir(&self.folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut files = Vec::new();
        for entry in entries {
            let entry = entry?;
            let metadata = entry.metadata()?;
            if metadata.is_file() {
                files.push((entry.file_name().to_string_lossy().into_owned(), metadata));
            }
        }
        Ok(files)
    }

    /// The bundles this daemon wrote; none when the record is missing or damaged, so that nothing
    /// is served that is not known to be a bundle.
    fn written(&self) -> Vec<Written> {
        std::fs::read(self.folder.join(RECORD))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn record(&self, written: &[Written]) -> std::io::Result<()> {
        let bytes = serde_json::to_vec(written)?;
        let partial = self.folder.join(format!("{RECORD}{PARTIAL}"));
        imperium_api::fs::replace_file(self.folder.join(RECORD), partial, bytes)
    }
}

/// A SHA-256 to copy a file into.
struct Hashing(Sha256);

impl std::io::Write for Hashing {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
