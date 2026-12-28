//! The manifest of a copy: every file's path, size and SHA-256, and every link's target.

use std::{collections::BTreeMap, fmt::Write as _, fs::File, io::Read};

pub(crate) use imperium_api::encoding::hex;
use serde::Serialize;
use sha2::{Digest, Sha256};

/// One path in a manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ManifestEntry {
    File {
        size: u64,
        sha256: String,
        /// The hard link count of the source, where the OS says (1 elsewhere).
        nlink: u64,
    },
    /// A link, or on Windows any reparse point, and what it names (empty if unreadable).
    Link { target: String },
}

/// The paths of a tree (relative, with `/`), sorted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Manifest {
    entries: BTreeMap<String, ManifestEntry>,
}

impl Manifest {
    pub(crate) fn insert(&mut self, path: String, entry: ManifestEntry) {
        self.entries.insert(path, entry);
    }

    #[must_use]
    pub fn get(&self, path: &str) -> Option<&ManifestEntry> {
        self.entries.get(path)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &ManifestEntry)> {
        self.entries
            .iter()
            .map(|(path, entry)| (path.as_str(), entry))
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The manifest as text, one line per path in sorted order: `F`, size, SHA-256 and path for
    /// a file, `L`, target and path for a link, tab separated, with backslash, tab and line
    /// breaks escaped. The hard link count is left out, so the text is the same for two copies of
    /// one tree whatever their links.
    #[must_use]
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        for (path, entry) in &self.entries {
            match entry {
                ManifestEntry::File { size, sha256, .. } => {
                    let _ = writeln!(out, "F\t{size}\t{sha256}\t{}", escape(path));
                }
                ManifestEntry::Link { target } => {
                    let _ = writeln!(out, "L\t{}\t{}", escape(target), escape(path));
                }
            }
        }
        out
    }

    /// The SHA-256 of [`Manifest::to_text`]: it ties a result to the exact files it describes.
    #[must_use]
    pub fn sha256(&self) -> String {
        hex(&Sha256::digest(self.to_text().as_bytes()))
    }
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out
}

/// The SHA-256 of everything `reader` yields, and how many bytes that was.
pub(crate) fn hash_reader(reader: &mut impl Read) -> std::io::Result<(String, u64)> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        hasher.update(&buffer[..read]);
        total += read as u64;
    }
    Ok((hex(&hasher.finalize()), total))
}

pub(crate) fn hash_file(file: &mut File) -> std::io::Result<(String, u64)> {
    hash_reader(file)
}
