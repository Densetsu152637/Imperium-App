//! Reading a bundle someone else made, for `session.import`.
//!
//! Everything in the file is untrusted. It is checked in full, in memory, before anything is
//! written: the archive's own records (read here, since a ZIP library merges entries that share
//! a name), every name, the manifest's list of files, and every entry's size and hash. Sizes a
//! header states are never trusted: bytes are counted while inflating.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read as _};
use std::path::Path;

use imperium_protocol::methods::BundleManifest;
use imperium_protocol::session::AgentEvent;
use zip::ZipArchive;

use super::{LIMITS, Limits, MANIFEST, artefacts::portable, sha256};
use crate::signing::{self, SIGNATURE_FILE};

/// The major bundle format this build reads.
const MAJOR: u64 = 1;

/// A bundle that passed every check.
pub(crate) struct Checked {
    /// Of the whole file.
    pub(crate) sha256: String,
    pub(crate) manifest: BundleManifest,
    /// Every entry but the manifest, by name.
    pub(crate) files: BTreeMap<String, Vec<u8>>,
}

/// Reads and checks the bundle at `path`. No message quotes the bundle's content.
pub(crate) fn read(path: &Path) -> Result<Checked, String> {
    let checked = read_within(path, LIMITS)?;
    if checked.files.contains_key(super::SINCE) {
        return Err("the bundle holds only part of a session".into());
    }
    Ok(checked)
}

#[cfg(feature = "handover")]
/// [`read`], also taking the `since` form, for the computer that holds its base.
pub(crate) fn read_returned(path: &Path) -> Result<Checked, String> {
    read_within(path, LIMITS)
}

fn read_within(path: &Path, limits: Limits) -> Result<Checked, String> {
    let unreadable = |error: std::io::Error| format!("could not read the bundle: {error}");
    let found = std::fs::metadata(path).map_err(unreadable)?;
    if !found.is_file() {
        return Err("the bundle is not a file".into());
    }
    // Stored entries and headers make a file a little larger than what it holds.
    let room = |holds: u64| holds + holds / 8;
    let largest = room(limits.pack_bundle_bytes.max(limits.bundle_bytes));
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(unreadable)?
        .take(largest + 1)
        .read_to_end(&mut bytes)
        .map_err(unreadable)?;
    // Only one with a checkpoint pack may be larger, as it may only be written so.
    let packed = bytes.len() as u64 > room(limits.bundle_bytes)
        && records(&bytes, limits.bundle_entries)?
            .iter()
            .any(|record| is_pack(&record.name));
    let most = if packed {
        largest
    } else {
        room(limits.bundle_bytes)
    };
    if bytes.len() as u64 > most {
        return Err("the bundle is larger than a bundle may be".into());
    }
    check(&bytes, limits)
}

fn check(bytes: &[u8], limits: Limits) -> Result<Checked, String> {
    let records = records(bytes, limits.bundle_entries)?;
    let mut lower = BTreeSet::new();
    for record in &records {
        check_name(&record.name)?;
        if !lower.insert(record.name.to_ascii_lowercase()) {
            return Err(format!("the bundle has two files named {}", record.name));
        }
    }
    let mut files = inflate(bytes, &records, limits)?;
    let manifest = files
        .remove(MANIFEST)
        .ok_or("the bundle has no manifest.json")?;
    let signature = files.remove(SIGNATURE_FILE);
    let written = manifest;
    let manifest = read_manifest(&written)?;
    // Before the file list is believed: the signature is over the list.
    signing::verify(manifest.signer.as_deref(), &written, signature.as_deref())?;
    check_files(&manifest, &files)?;
    check_content(&files)?;
    Ok(Checked {
        sha256: sha256(bytes),
        manifest,
        files,
    })
}

/// One entry as the central directory records it, its local header checked against it.
struct Record {
    name: String,
    header_start: u64,
    compressed: u64,
}

const DAMAGED: &str = "the bundle is damaged or is not a ZIP file";

fn u16_at(bytes: &[u8], at: usize) -> Result<usize, String> {
    let found = bytes.get(at..at + 2).ok_or(DAMAGED)?;
    Ok(usize::from(u16::from_le_bytes([found[0], found[1]])))
}

fn u32_at(bytes: &[u8], at: usize) -> Result<usize, String> {
    let found = bytes.get(at..at + 4).ok_or(DAMAGED)?;
    let value = u32::from_le_bytes([found[0], found[1], found[2], found[3]]);
    // All ones means the value is in a ZIP64 record, which no bundle needs.
    if value == u32::MAX {
        return Err(DAMAGED.into());
    }
    usize::try_from(value).map_err(|_| DAMAGED.into())
}

/// An extra field that renames an entry for some readers and not for others.
fn renames(mut extra: &[u8]) -> bool {
    while extra.len() >= 4 {
        let id = u16::from_le_bytes([extra[0], extra[1]]);
        if id == 0x7075 {
            return true;
        }
        let len = usize::from(u16::from_le_bytes([extra[2], extra[3]]));
        extra = extra.get(4 + len..).unwrap_or_default();
    }
    false
}

fn records(bytes: &[u8], most: usize) -> Result<Vec<Record>, String> {
    const END: usize = 22;
    let last = bytes.len().checked_sub(END).ok_or(DAMAGED)?;
    let end = (last.saturating_sub(usize::from(u16::MAX))..=last)
        .rev()
        .find(|&at| {
            bytes[at..at + 4] == *b"PK\x05\x06"
                && u16_at(bytes, at + 20).is_ok_and(|comment| at + END + comment == bytes.len())
        })
        .ok_or(DAMAGED)?;
    let count = u16_at(bytes, end + 10)?;
    if u16_at(bytes, end + 4)? != 0 || u16_at(bytes, end + 6)? != 0 {
        return Err(DAMAGED.into());
    }
    if u16_at(bytes, end + 8)? != count {
        return Err(DAMAGED.into());
    }
    if count > most {
        return Err("the bundle has more files than a bundle may".into());
    }
    let start = u32_at(bytes, end + 16)?;
    if start.checked_add(u32_at(bytes, end + 12)?) != Some(end) {
        return Err(DAMAGED.into());
    }
    let mut at = start;
    let mut records = Vec::with_capacity(count);
    for _ in 0..count {
        if bytes.get(at..at + 4) != Some(b"PK\x01\x02") {
            return Err(DAMAGED.into());
        }
        let method = u16_at(bytes, at + 10)?;
        let compressed = u32_at(bytes, at + 20)?;
        let (name_len, extra_len) = (u16_at(bytes, at + 28)?, u16_at(bytes, at + 30)?);
        let comment_len = u16_at(bytes, at + 32)?;
        // The top half of the external attributes is a Unix file mode, when there is one.
        let mode = u16_at(bytes, at + 40)? & 0o170_000;
        let local = u32_at(bytes, at + 42)?;
        let name = bytes.get(at + 46..at + 46 + name_len).ok_or(DAMAGED)?;
        let name =
            std::str::from_utf8(name).map_err(|_| "the bundle has a file name that is not text")?;
        let extra = bytes
            .get(at + 46 + name_len..at + 46 + name_len + extra_len)
            .ok_or(DAMAGED)?;
        if mode != 0 && mode != 0o100_000 {
            return Err(format!(
                "{name:?} in the bundle is a link, not a plain file"
            ));
        }
        if bytes.get(local..local + 4) != Some(b"PK\x03\x04") {
            return Err(format!("{name:?} in the bundle is damaged"));
        }
        let (local_name_len, local_extra_len) =
            (u16_at(bytes, local + 26)?, u16_at(bytes, local + 28)?);
        let local_name = bytes.get(local + 30..local + 30 + local_name_len);
        let local_extra_at = local + 30 + local_name_len;
        let local_extra = bytes
            .get(local_extra_at..local_extra_at + local_extra_len)
            .ok_or(DAMAGED)?;
        if local_name != Some(name.as_bytes())
            || u16_at(bytes, local + 8)? != method
            || renames(extra)
            || renames(local_extra)
        {
            return Err(format!(
                "{name:?} in the bundle does not match its own header"
            ));
        }
        if local_extra_at + local_extra_len + compressed > start {
            return Err(format!("{name:?} in the bundle is damaged"));
        }
        records.push(Record {
            name: name.to_string(),
            header_start: local as u64,
            compressed: compressed as u64,
        });
        at += 46 + name_len + extra_len + comment_len;
    }
    if at != end {
        return Err(DAMAGED.into());
    }
    Ok(records)
}

/// Only the names the builder writes: the five files at the top, and one level of `agents/` and
/// `artefacts/`, each a name that is safe as a file on every system.
fn check_name(name: &str) -> Result<(), String> {
    let fine = match name.split_once('/') {
        None => portable(name),
        Some(("agents" | "artefacts", file)) => portable(file),
        Some(_) => false,
    };
    if fine {
        Ok(())
    } else {
        Err(format!("the bundle has an unsafe file name: {name:?}"))
    }
}

/// Whether `name` is one a checkpoint pack is written under.
fn is_pack(name: &str) -> bool {
    name == "checkpoints.pack"
        || name
            .strip_prefix("checkpoints-")
            .and_then(|rest| rest.strip_suffix(".pack"))
            .is_some_and(|index| !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()))
}

fn inflate(
    bytes: &[u8],
    records: &[Record],
    limits: Limits,
) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|_| DAMAGED)?;
    if archive.len() != records.len() {
        return Err(DAMAGED.into());
    }
    // As the writer counts it: a bundle with a pack may hold more, all entries together.
    let mut left = match records.iter().any(|record| is_pack(&record.name)) {
        true => limits.pack_bundle_bytes,
        false => limits.bundle_bytes,
    };
    let mut files = BTreeMap::new();
    for (index, record) in records.iter().enumerate() {
        let name = &record.name;
        let damaged = || format!("{name} in the bundle is damaged");
        let entry = archive.by_index(index).map_err(|_| damaged())?;
        // The library must be reading the record that was checked.
        if entry.name().map_err(|_| damaged())? != name.as_str()
            || entry.header_start() != record.header_start
        {
            return Err(damaged());
        }
        let dense = record.compressed.saturating_mul(limits.ratio);
        let most = dense.min(left);
        let mut content = Vec::new();
        entry
            .take(most + 1)
            .read_to_end(&mut content)
            .map_err(|_| damaged())?;
        let size = content.len() as u64;
        if size > most {
            return Err(if size > dense {
                format!(
                    "{name} in the bundle unpacks to over {} times its size",
                    limits.ratio
                )
            } else {
                "the bundle unpacks to more than a bundle may hold".into()
            });
        }
        left -= size;
        files.insert(name.clone(), content);
    }
    Ok(files)
}

fn read_manifest(bytes: &[u8]) -> Result<BundleManifest, String> {
    const UNREADABLE: &str = "manifest.json in the bundle could not be read";
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| UNREADABLE)?;
    // The version first: a newer major may have nothing else in common with this one.
    let format = value["format"].as_str().ok_or(UNREADABLE)?;
    let major = format
        .split_once('.')
        .and_then(|(major, _)| major.parse::<u64>().ok())
        .ok_or(UNREADABLE)?;
    if major != MAJOR {
        let shown: String = format
            .chars()
            .filter(char::is_ascii_graphic)
            .take(16)
            .collect();
        return Err(format!(
            "the bundle is format {shown}; this build reads {MAJOR}.x"
        ));
    }
    serde_json::from_value(value).map_err(|_| UNREADABLE.into())
}

/// The manifest lists exactly the other files, each with its size and hash.
fn check_files(manifest: &BundleManifest, files: &BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    let mut listed = BTreeSet::new();
    for entry in &manifest.files {
        let content = files
            .get(&entry.name)
            .filter(|_| listed.insert(entry.name.as_str()))
            .ok_or("the manifest lists a file the bundle does not hold once")?;
        if content.len() as u64 != entry.size || sha256(content) != entry.sha256 {
            return Err(format!(
                "{} in the bundle does not match the manifest",
                entry.name
            ));
        }
    }
    if let Some(extra) = files.keys().find(|name| !listed.contains(name.as_str())) {
        return Err(format!("{extra} is in the bundle but not in its manifest"));
    }
    Ok(())
}

/// What the daemon will read back must be readable: a journal line that is not an event would be
/// skipped silently.
fn check_content(files: &BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    let text = |name: &str| {
        files
            .get(name)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .ok_or_else(|| format!("the bundle has no readable {name}"))
    };
    for (index, line) in text("journal.jsonl")?.lines().enumerate() {
        if serde_json::from_str::<AgentEvent>(line).is_err() {
            return Err(format!(
                "line {} of journal.jsonl is not an event this build knows",
                index + 1
            ));
        }
    }
    if !serde_json::from_str::<serde_json::Value>(text("conversation.json")?)
        .is_ok_and(|value| value.is_array())
    {
        return Err("conversation.json in the bundle is not a conversation".into());
    }
    let turns = text("turns.jsonl")?;
    if turns
        .lines()
        .any(|line| serde_json::from_str::<serde_json::Value>(line).is_err())
    {
        return Err("turns.jsonl in the bundle could not be read".into());
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Write as _;

    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    use super::*;

    const EVENTS: &str = "";

    /// A ZIP of `entries`.
    pub(crate) fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, content) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(content).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    /// A bundle of `entries` with a manifest that lists them.
    pub(crate) fn bundle(format: &str, entries: &[(&str, &[u8])]) -> Vec<u8> {
        let files: Vec<_> = entries
            .iter()
            .map(|(name, content)| {
                serde_json::json!({"name": name, "size": content.len(), "sha256": sha256(content)})
            })
            .collect();
        let manifest = serde_json::json!({
            "format": format, "session_id": "source", "title": "t", "created_at": null,
            "bundled_at": 1, "app_version": "0", "environment": null, "models": [],
            "redaction": {"counts": [], "artefacts": [], "too_short": [], "spans": [], "duration_ms": 0},
            "files": files, "signer": null,
        })
        .to_string();
        let mut all = vec![(MANIFEST, manifest.as_bytes())];
        all.extend_from_slice(entries);
        zip(&all)
    }

    fn base() -> Vec<(&'static str, &'static [u8])> {
        vec![
            ("journal.jsonl", EVENTS.as_bytes()),
            ("conversation.json", b"[]"),
            ("turns.jsonl", b""),
        ]
    }

    fn refusal(bytes: &[u8]) -> String {
        check(bytes, LIMITS).err().expect("refused")
    }

    #[test]
    fn a_whole_bundle_passes() {
        check(&bundle("1.0", &base()), LIMITS).unwrap();
    }

    #[test]
    fn a_newer_major_is_refused_by_name() {
        assert!(refusal(&bundle("2.0", &base())).contains("2.0"));
    }

    #[test]
    fn unsafe_names_are_refused() {
        for name in [
            "../x",
            "C:\\x",
            "/x",
            "NUL",
            "CON.txt",
            "artefacts/a.",
            "artefacts/a ",
            "artefacts/a:b",
            "artefacts/../x",
        ] {
            let mut entries = base();
            entries.push((name, b"x"));
            assert!(
                refusal(&bundle("1.0", &entries)).contains("unsafe"),
                "{name}"
            );
        }
    }

    #[test]
    fn extra_case_twins_and_header_mismatches_are_refused() {
        let extra = zip(&[(MANIFEST, b"{}"), ("artefacts/x", b"x")]);
        check(&extra, LIMITS).err().unwrap();
        let mut entries = base();
        entries.push(("artefacts/a", b"1"));
        entries.push(("artefacts/A", b"2"));
        assert!(refusal(&bundle("1.0", &entries)).contains("two files"));
        let mut bytes = bundle("1.0", &base());
        // The first local header's name starts after its 30 fixed bytes.
        bytes[30] = b'M';
        assert!(refusal(&bytes).contains("header"));
        let mut entries = base();
        entries.push(("artefacts/y", b"y"));
        let whole = bundle("1.0", &entries);
        let mut archive = ZipArchive::new(Cursor::new(whole.as_slice())).unwrap();
        let mut manifest = String::new();
        archive
            .by_index(0)
            .unwrap()
            .read_to_string(&mut manifest)
            .unwrap();
        let mut listed: serde_json::Value = serde_json::from_str(&manifest).unwrap();
        listed["files"].as_array_mut().unwrap().pop();
        let listed = listed.to_string();
        let mut all = vec![(MANIFEST, listed.as_bytes())];
        all.extend_from_slice(&entries);
        assert!(refusal(&zip(&all)).contains("not in its manifest"));
    }

    #[test]
    fn a_link_entry_is_refused() {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .add_symlink("artefacts/l", "/etc/passwd", SimpleFileOptions::default())
            .unwrap();
        let bytes = writer.finish().unwrap().into_inner();
        assert!(refusal(&bytes).contains("link"));
    }

    #[test]
    fn a_flipped_byte_names_the_file() {
        let mut bytes = bundle("1.0", &base());
        let at = bytes
            .windows(17)
            .position(|window| window == b"conversation.json")
            .unwrap();
        // The manifest lists the name first; the entry's own data follows its local header.
        let at = at
            + 1
            + bytes[at + 1..]
                .windows(17)
                .position(|window| window == b"conversation.json")
                .unwrap();
        bytes[at + 17] ^= 0xff;
        assert!(refusal(&bytes).contains("conversation.json"));
    }

    #[test]
    fn a_bomb_stops_at_the_limit() {
        let zeros = vec![0_u8; 4 * 1024 * 1024];
        let mut entries = base();
        entries.push(("artefacts/zeros", &zeros));
        assert!(refusal(&bundle("1.0", &entries)).contains("times its size"));
    }
}

#[cfg(test)]
mod pack_limit_tests {
    use std::io::Write as _;

    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    use super::*;

    fn unpacked(name: &str) -> Result<usize, String> {
        let limits = Limits {
            bundle_bytes: 10,
            pack_bundle_bytes: 1000,
            ..LIMITS
        };
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file(name, stored).unwrap();
        zip.write_all(&[7; 100]).unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        let records = records(&bytes, limits.bundle_entries)?;
        inflate(&bytes, &records, limits).map(|files| files.len())
    }

    #[test]
    fn a_pack_may_be_as_large_as_it_may_be_written() {
        assert_eq!(unpacked("checkpoints.pack"), Ok(1));
        assert_eq!(unpacked("checkpoints-1.pack"), Ok(1));
        assert!(unpacked("journal.jsonl").is_err());
    }
}
