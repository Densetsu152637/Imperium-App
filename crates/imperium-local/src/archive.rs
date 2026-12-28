//! Unpacking a downloaded release archive safely: capped in size, entries and compression ratio,
//! with entries that leave the destination refused. Shared by every installer of a release.

use std::path::{Component, Path, PathBuf};

use crate::runtime::{InstallError, io};

/// What one archive may unpack to. An archive that goes past any limit is refused with
/// `InvalidData` and the staging folder holding the partial tree is removed.
///
/// llama.cpp's largest release (a CUDA build plus its runtime libraries) unpacks to a few GiB in
/// a few hundred files, so the real limits leave generous headroom while still stopping a
/// decompression bomb or an archive of millions of entries from filling the disk. Sizes are
/// counted from the bytes actually written or decompressed, never from sizes an entry declares.
/// The one declared figure used is a zip entry's compressed size, which bounds the ratio check
/// (the zip crate reads no more than that from the file). Sparse tar entries, whose holes would
/// expand without being counted, are refused.
#[derive(Clone, Copy)]
pub(crate) struct Limits {
    /// Total bytes unpacked from one archive (for a tar, decompressed bytes including headers).
    pub(crate) bytes: u64,
    /// Entries (files, folders and links) in one archive.
    pub(crate) entries: usize,
    /// A zip entry over this many bytes must not expand more than `ratio` times its compressed
    /// size.
    pub(crate) ratio_floor: u64,
    /// The largest uncompressed-to-compressed ratio allowed for a zip entry over `ratio_floor`.
    pub(crate) ratio: u64,
}

/// The limits for real installs: 8 GiB, 20 000 entries, and no entry over 100 MB that expands
/// more than 200:1.
pub(crate) const LIMITS: Limits = Limits {
    bytes: 8 << 30,
    entries: 20_000,
    ratio_floor: 100_000_000,
    ratio: 200,
};

pub(crate) fn over_limit(message: String) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, message)
}

pub(crate) fn too_many_bytes(limits: Limits) -> std::io::Error {
    over_limit(format!(
        "archive unpacks to more than {} bytes",
        limits.bytes
    ))
}

/// Unpacks a `.zip` or `.tar.gz`; both refuse entries that would land outside `into` and
/// archives that go past [`LIMITS`].
pub(crate) fn extract(archive: &Path, into: &Path) -> Result<(), InstallError> {
    let context = || format!("unpacking {}", archive.display());
    let file = std::fs::File::open(archive).map_err(io(archive.display().to_string()))?;
    std::fs::create_dir_all(into).map_err(io(into.display().to_string()))?;
    if archive.extension().is_some_and(|ext| ext == "zip") {
        extract_zip(file, into, LIMITS).map_err(io(context()))
    } else {
        extract_tar(flate2::read::GzDecoder::new(file), into, LIMITS).map_err(io(context()))
    }
    .map(|_skipped| ())
}

/// What [`extract_source`] did not unpack as the archive has it.
pub(crate) struct Skipped {
    /// Entries whose names mean something else on Windows (see [`windows_unsafe_name`]).
    pub(crate) unsafe_names: usize,
    /// Links with nothing behind them in the archive: dangling or circular.
    pub(crate) links: usize,
}

/// Unpacks a source `.tar.gz` into the empty folder `into` without making any link, which an
/// ordinary Windows user may not do: each link becomes a copy of what it points to in the
/// archive, or is left out when nothing lies behind it. A link that leads out is refused.
pub(crate) fn extract_source(archive: &Path, into: &Path) -> Result<Skipped, InstallError> {
    let file = std::fs::File::open(archive).map_err(io(archive.display().to_string()))?;
    std::fs::create_dir_all(into).map_err(io(into.display().to_string()))?;
    let reader = flate2::read::GzDecoder::new(file);
    unpack_tar(reader, into, LIMITS, Links::Copy)
        .map_err(io(format!("unpacking {}", archive.display())))
}

/// Fails with `InvalidData` once more than `left` bytes have been read through it, and records
/// that it did so in `tripped` so the cause survives whatever wraps the error.
pub(crate) struct CappedReader<R> {
    inner: R,
    left: u64,
    tripped: std::rc::Rc<std::cell::Cell<bool>>,
}

impl<R: std::io::Read> std::io::Read for CappedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let read = self.inner.read(buf)?;
        match self.left.checked_sub(read as u64) {
            Some(left) => self.left = left,
            None => {
                self.tripped.set(true);
                return Err(over_limit("archive is over the byte limit".into()));
            }
        }
        Ok(read)
    }
}

/// Whether a file name means something else on Windows: a drive or alternate data stream (`:`),
/// a trailing dot or space, or a reserved device name (`CON`, `NUL`, `COM1`, ...) with any
/// extension. Refused in every archive, so one made on another system cannot reach a device or
/// hide a stream on Windows.
pub(crate) fn windows_unsafe_name(name: &str) -> bool {
    if name.contains(':') || name.ends_with('.') || name.ends_with(' ') {
        return true;
    }
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        upper
            .strip_prefix(prefix)
            .is_some_and(|digit| digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit())
    })
}

/// Whether any component of `path` is a name Windows reads as a device or a data stream.
pub(crate) fn has_windows_unsafe_component(path: &Path) -> bool {
    path.components().any(|part| {
        matches!(part, std::path::Component::Normal(name) if windows_unsafe_name(&name.to_string_lossy()))
    })
}

/// Refuses tar entries other than regular files, folders and links that stay inside the archive:
/// sparse files, devices, FIFOs and unknown types (which the tar crate would write as regular
/// files), and symlinks or hard links whose target is absolute or contains `..`.
pub(crate) fn check_tar_entry<R: std::io::Read>(entry: &tar::Entry<'_, R>) -> std::io::Result<()> {
    let kind = entry.header().entry_type();
    let name = || String::from_utf8_lossy(&entry.path_bytes()).into_owned();
    let refuse = |why: &str| over_limit(format!("refusing tar entry {:?}: {why}", name()));
    if kind.is_gnu_sparse() {
        return Err(refuse("sparse files are not allowed"));
    }
    // `git archive` and some posix tars lead with a pax global header; the tar crate writes
    // nothing for it.
    if kind.is_pax_global_extensions() {
        return Ok(());
    }
    if kind.is_symlink() || kind.is_hard_link() {
        let target = entry
            .link_name()?
            .ok_or_else(|| refuse("link has no target"))?;
        if !target
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
        {
            return Err(refuse("link target is absolute or contains `..`"));
        }
        return Ok(());
    }
    if kind.is_file() || kind.is_dir() || kind.is_contiguous() {
        return Ok(());
    }
    Err(refuse("not a regular file, folder or link"))
}

/// Unpacks a tar stream into `into`. The tar crate's own path checks apply to each entry
/// (`unpack_in` skips an entry that would leave `into`, which is refused here), the entry count
/// is capped, and the decompressed stream is capped, so a small archive cannot expand without
/// bound. Long-name and pax headers are read whole by the tar crate, but only from that capped
/// stream. Entries are unpacked one at a time, so the crate's deferred handling of read-only
/// folders (applied after the whole archive) is lost; llama.cpp's folders are 0755.
pub(crate) fn extract_tar(
    reader: impl std::io::Read,
    into: &Path,
    limits: Limits,
) -> std::io::Result<usize> {
    unpack_tar(reader, into, limits, Links::Create).map(|skipped| skipped.unsafe_names)
}

/// What a tar unpacking does with a link.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Links {
    /// Made as the archive has it, under [`check_tar_entry`].
    Create,
    /// Never made: copied from inside the archive afterwards (see [`copy_links`]).
    Copy,
}

fn unpack_tar(
    reader: impl std::io::Read,
    into: &Path,
    limits: Limits,
    links: Links,
) -> std::io::Result<Skipped> {
    let tripped = std::rc::Rc::new(std::cell::Cell::new(false));
    let capped = CappedReader {
        inner: reader,
        left: limits.bytes,
        tripped: tripped.clone(),
    };
    let unpack = || -> std::io::Result<Skipped> {
        let mut skipped = 0;
        let mut pending = Vec::new();
        let (mut entries, mut bytes) = (0, 0);
        let mut archive = tar::Archive::new(capped);
        for (count, entry) in archive.entries()?.enumerate() {
            if count >= limits.entries {
                return Err(over_limit(format!(
                    "archive holds more than {} entries",
                    limits.entries
                )));
            }
            let mut entry = entry?;
            entries += 1;
            let kind = entry.header().entry_type();
            let copied = links == Links::Copy && (kind.is_symlink() || kind.is_hard_link());
            if !copied {
                check_tar_entry(&entry)?;
            }
            // The archive is checked against a digest the caller pinned, so an entry whose name
            // Windows would read as a device or a data stream is skipped, not a reason to refuse
            // the whole archive (SearXNG ships files named `...searxng.conf:socket`). Traversal,
            // links and the other refusals above are decided before this.
            if let Ok(path) = entry.path()
                && has_windows_unsafe_component(&path)
            {
                tracing::info!(entry = %path.display(), "skipped a tar entry with a Windows-reserved name");
                skipped += 1;
                continue;
            }
            if copied {
                pending.push(Link::of(&entry)?);
                continue;
            }
            bytes += entry.size();
            if !entry.unpack_in(into)? {
                let name = entry.path_bytes().into_owned();
                return Err(over_limit(format!(
                    "refusing tar entry {:?}: path escapes the destination",
                    String::from_utf8_lossy(&name)
                )));
            }
        }
        let budget = Limits {
            bytes: limits.bytes.saturating_sub(bytes),
            entries: limits.entries.saturating_sub(entries),
            ..limits
        };
        Ok(Skipped {
            unsafe_names: skipped,
            links: copy_links(into, pending, budget)?,
        })
    };
    unpack().map_err(|error| {
        if tripped.get() {
            too_many_bytes(limits)
        } else {
            error
        }
    })
}

/// A link of a tar that is to be copied: both paths relative to the destination.
struct Link {
    at: PathBuf,
    target: PathBuf,
}

impl Link {
    /// Reads the link without touching the disk, refusing one whose own path or whose target
    /// leads out of the archive. `..` is resolved by name, which is safe as no link is made.
    fn of<R: std::io::Read>(entry: &tar::Entry<'_, R>) -> std::io::Result<Self> {
        let path = entry.path()?;
        let refuse = |why: &str| {
            over_limit(format!(
                "refusing tar entry {:?}: {why}",
                path.to_string_lossy()
            ))
        };
        let mut at = PathBuf::new();
        for part in path.components() {
            match part {
                Component::Normal(name) => at.push(name),
                Component::CurDir => {}
                _ => return Err(refuse("path leads out of the archive")),
            }
        }
        let link = entry
            .link_name()?
            .ok_or_else(|| refuse("link has no target"))?;
        // A symlink is read from its own folder, a hard link from the top of the archive.
        let mut target = if entry.header().entry_type().is_symlink() {
            at.parent().map(Path::to_path_buf).unwrap_or_default()
        } else {
            PathBuf::new()
        };
        for part in link.components() {
            match part {
                Component::Normal(name) => target.push(name),
                Component::CurDir => {}
                Component::ParentDir if target.pop() => {}
                _ => return Err(refuse("link target leads out of the archive")),
            }
        }
        Ok(Link { at, target })
    }
}

/// Whether `path` is `base` or lies under it, without regard to case: Windows and macOS read
/// `dir` and `Dir` as one folder.
fn is_under(path: &Path, base: &Path) -> bool {
    let mut parts = path.components();
    base.components().all(|wanted| {
        parts.next().is_some_and(|part| {
            part.as_os_str().to_string_lossy().to_lowercase()
                == wanted.as_os_str().to_string_lossy().to_lowercase()
        })
    })
}

/// Copies what each link points to into its place, and returns how many were left out because
/// nothing lies behind them. A link waits for the links at or under its target, so a chain or a
/// folder holding links copies whole; what never stops waiting is a circle.
fn copy_links(into: &Path, mut pending: Vec<Link>, mut budget: Limits) -> std::io::Result<usize> {
    let mut left_out = 0;
    loop {
        let before = pending.len();
        let mut index = 0;
        while index < pending.len() {
            let Link { at, target } = &pending[index];
            let source = into.join(target);
            // A device name is never opened, and a folder is never copied into itself.
            if has_windows_unsafe_component(target) || is_under(at, target) {
                left_out += 1;
            } else if pending.iter().any(|other| is_under(&other.at, target))
                || source.symlink_metadata().is_err()
            {
                index += 1;
                continue;
            } else {
                let to = into.join(at);
                if to.symlink_metadata().is_ok() {
                    left_out += 1;
                } else {
                    if let Some(parent) = to.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    copy_tree(&source, &to, &mut budget)?;
                }
            }
            pending.remove(index);
        }
        if pending.len() == before {
            return Ok(left_out + pending.len());
        }
    }
}

/// Copies a file or folder this unpacking wrote, within what is left of the archive's limits, so
/// many links to a large folder cannot fill the disk.
fn copy_tree(from: &Path, to: &Path, budget: &mut Limits) -> std::io::Result<()> {
    let found = from.symlink_metadata()?;
    budget.entries = budget
        .entries
        .checked_sub(1)
        .ok_or_else(|| over_limit("the archive's links hold too many entries".into()))?;
    if found.is_dir() {
        std::fs::create_dir(to)?;
        for child in std::fs::read_dir(from)? {
            let child = child?;
            copy_tree(&child.path(), &to.join(child.file_name()), budget)?;
        }
    } else if found.is_file() {
        budget.bytes = budget
            .bytes
            .checked_sub(found.len())
            .ok_or_else(|| over_limit("the archive's links hold too many bytes".into()))?;
        std::fs::copy(from, to)?;
    }
    Ok(())
}

/// Unpacks a zip into `into`, writing only regular files and folders beneath it.
///
/// Entries with an absolute path, a `..` component or a drive prefix are refused, as are symlinks
/// and any other non-regular entry (a FIFO or device entry, which the zip crate would otherwise
/// write as an ordinary file), so nothing can land or link outside `into`. Files are created
/// exclusively, so an entry can never be written through an existing link. The entry count and
/// the bytes actually written are held to `limits`.
pub(crate) fn extract_zip(
    file: std::fs::File,
    into: &Path,
    limits: Limits,
) -> std::io::Result<usize> {
    use std::io::Read;
    let refuse = |name: &str, why: &str| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("refusing zip entry {name:?}: {why}"),
        )
    };
    let mut archive = zip::ZipArchive::new(file).map_err(std::io::Error::other)?;
    if archive.len() > limits.entries {
        return Err(over_limit(format!(
            "archive holds more than {} entries",
            limits.entries
        )));
    }
    let mut written_total = 0u64;
    let mut skipped = 0;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(std::io::Error::other)?;
        let name = entry
            .name()
            .map_err(|_| refuse("?", "unreadable entry name"))?
            .into_owned();
        if name.split(['/', '\\']).any(|part| part == "..") {
            return Err(refuse(&name, "contains `..`"));
        }
        let bytes = name.as_bytes();
        if name.starts_with(['/', '\\']) || (bytes.len() > 1 && bytes[1] == b':') {
            return Err(refuse(&name, "path is absolute"));
        }
        // `..` and absolute paths are refused above. A name Windows reads as a device or a data
        // stream is skipped, as in a tar. This is checked on the raw name, before `enclosed_name`,
        // which on Windows rejects a `:` component as if it escaped the destination.
        if name.split(['/', '\\']).any(windows_unsafe_name) {
            tracing::info!(entry = %name, "skipped a zip entry with a Windows-reserved name");
            skipped += 1;
            continue;
        }
        let relative = entry
            .enclosed_name()
            .ok_or_else(|| refuse(&name, "path escapes the destination"))?;
        if !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
        {
            return Err(refuse(&name, "path is absolute or has a prefix"));
        }
        // Only regular files and folders. `is_file` is just "not a folder and not a symlink", so
        // a FIFO or device entry has to be refused by its unix file type.
        if entry.is_symlink() {
            return Err(refuse(&name, "symlinks are not allowed"));
        }
        if let Some(kind) = entry.unix_mode().map(|mode| mode & 0o170_000) {
            let allowed = kind == 0 || kind == 0o100_000 || (kind == 0o040_000 && entry.is_dir());
            if !allowed {
                return Err(refuse(&name, "not a regular file or folder"));
            }
        }
        let target = into.join(&relative);
        if entry.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if !entry.is_file() {
            return Err(refuse(&name, "not a regular file"));
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Read one byte past the allowance, so exceeding it is seen without writing much more.
        let remaining = limits.bytes - written_total;
        let ratio_cap = entry
            .compressed_size()
            .saturating_mul(limits.ratio)
            .max(limits.ratio_floor);
        let allowed = remaining.min(ratio_cap);
        let mut out = std::fs::File::create_new(&target)?;
        let written = std::io::copy(&mut (&mut entry).take(allowed + 1), &mut out)?;
        drop(out);
        if written > allowed {
            return Err(if allowed == remaining {
                too_many_bytes(limits)
            } else {
                refuse(&name, "expands too much for its compressed size")
            });
        }
        written_total += written;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode & 0o777))?;
        }
    }
    Ok(skipped)
}
