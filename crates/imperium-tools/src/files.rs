use std::ops::Range;
use std::path::{Path, PathBuf};

use tokio::io::{AsyncReadExt, AsyncSeekExt};

use crate::edit_match::replace_matches;
use crate::edit_result::{MAX_DIFF_BYTES, changed_lines, changed_regions};
use crate::file_locks::{self, FileGuard, hooks};
use crate::last_read::{Stamp, stamp};
use crate::syntax_note::syntax_note;
use crate::{ToolError, Workspace, remote_files};

/// Largest text returned to the model from one read, in characters (the line numbers and
/// notes count), and the budget of a read that gives a `limit`.
const MAX_READ_CHARS: usize = 100_000;

/// Lines one read returns when the call gives no `limit`, so a small model's context is not
/// filled by a large file; a note says how to read on.
const DEFAULT_READ_LINES: usize = 2000;

/// Character budget of a read with no `limit` and no known context window.
const DEFAULT_READ_BUDGET: usize = 32_000;

/// The context window a hosted model is assumed to have when the model table does not give
/// one: hosted models read far more than the 32k-character default allows, so a read with no
/// `limit` gets the full [`MAX_READ_CHARS`] budget (an eighth of this window, 4 characters a
/// token). A local model with an unknown window keeps the default.
pub const HOSTED_UNKNOWN_WINDOW_TOKENS: u64 = 200_000;

/// Smallest character budget a window can give a read with no `limit`.
const MIN_READ_BUDGET: usize = 8_000;

/// Entries one `list_dir` call returns; a longer folder is paged with `offset`.
const MAX_LIST_ENTRIES: usize = 500;

/// What one read may return, in characters: with an explicit `limit` the ceiling; without
/// one, about an eighth of the agent's context window (4 characters a token, at least
/// [`MIN_READ_BUDGET`]), or [`DEFAULT_READ_BUDGET`] when the window is not known.
fn read_budget(limit: Option<usize>, window_tokens: Option<u64>) -> usize {
    if limit.is_some() {
        return MAX_READ_CHARS;
    }
    match window_tokens {
        Some(window) => usize::try_from(window / 8 * 4)
            .unwrap_or(usize::MAX)
            .clamp(MIN_READ_BUDGET, MAX_READ_CHARS),
        None => DEFAULT_READ_BUDGET,
    }
}

/// [`read_file_in`] for a caller that does not know the agent's context window.
#[cfg(test)]
pub(crate) async fn read_file(
    workspace: &Workspace,
    path: &str,
    offset: Option<usize>,
    limit: Option<usize>,
) -> Result<String, ToolError> {
    read_file_in(workspace, path, offset, limit, None).await
}

/// Reads a text file as numbered lines. `window_tokens` is the calling agent's context window,
/// when known; it sizes the character budget of a read that gives no `limit`.
pub(crate) async fn read_file_in(
    workspace: &Workspace,
    path: &str,
    offset: Option<usize>,
    limit: Option<usize>,
    window_tokens: Option<u64>,
) -> Result<String, ToolError> {
    let bytes = if workspace.runtime().is_some() {
        remote_files::read_bytes(workspace, path).await?
    } else {
        let full = workspace.resolve(path)?;
        if tokio::fs::metadata(&full)
            .await
            .is_ok_and(|meta| meta.is_dir())
        {
            return Err(ToolError::Invalid(format!(
                "{path} is a directory; use list_dir to see what is in it"
            )));
        }
        let bytes = tokio::fs::read(&full)
            .await
            .map_err(|error| ToolError::Io(format!("{path}: {error}")))?;
        // The whole file, whichever lines are shown.
        if let (Some(record), Ok(key)) = (workspace.last_read(), file_locks::key_for(&full)) {
            let modified = tokio::fs::metadata(&full)
                .await
                .and_then(|meta| meta.modified())
                .ok();
            record.read(key, stamp(&bytes, modified), offset.unwrap_or(1) <= 1);
        }
        bytes
    };
    let (text, note) = readable_text(bytes, path)?;
    let budget = read_budget(limit, window_tokens);
    let start = offset.unwrap_or(1).max(1) - 1;
    let total = text.lines().count();
    let lines = text
        .lines()
        .skip(start)
        .take(limit.unwrap_or(DEFAULT_READ_LINES))
        .enumerate();
    let mut out = String::new();
    if let Some(note) = note {
        out.push_str(&format!("[note: {note}]\n"));
    }
    let mut chars = out.chars().count();
    // The last whole line shown, and why the read stopped early, if the budget did it.
    let mut last = start;
    let mut stopped_by_budget = false;
    let mut oversize = false;
    for (index, line) in lines {
        let number = start + index + 1;
        let numbered = format!("{number:>6}\t{line}\n");
        let length = numbered.chars().count();
        if chars + length > budget {
            if last == start {
                // The first line alone is past the budget (a minified file): its start is shown.
                // Masked before the cut, so no part of an Imperium key is left in the clear.
                out.extend(
                    imperium_api::mask_keys(&numbered)
                        .chars()
                        .take(budget.saturating_sub(chars)),
                );
                out.push('\n');
                oversize = true;
            }
            stopped_by_budget = true;
            break;
        }
        out.push_str(&numbered);
        chars += length;
        last = number;
    }
    if oversize {
        out.push_str(&format!(
            "[truncated: line {} is longer than the {budget}-character read budget; use grep to find the part you need]\n",
            start + 1
        ));
    } else if last == start {
        out.push_str(&format!("[no lines in that range; the file has {total}]"));
    } else if last < total {
        let why = if stopped_by_budget {
            format!("; stopped at the {budget}-character read budget")
        } else {
            String::new()
        };
        out.push_str(&format!(
            "[lines {}-{last} of {total}{why}; use offset={} to read more]\n",
            start + 1,
            last + 1
        ));
    }
    Ok(out)
}

/// How much of a valid-UTF-8 file is scanned for NUL bytes before it is called binary.
const NUL_SCAN_BYTES: usize = 8 * 1024;

/// The text of a file's bytes for reading: UTF-8, or UTF-16 when it starts with a byte order
/// mark (what PowerShell's `>` and many Windows tools write). Editing keeps to UTF-8, so a
/// UTF-16 file is never rewritten in another encoding.
///
/// A file that is not valid in its encoding is still read when it is text (no NUL bytes in a
/// UTF-8 file): the bad bytes show as U+FFFD and the second value says so for a note to the
/// model. A file with NUL bytes and no byte order mark is binary and is refused.
fn readable_text(bytes: Vec<u8>, shown: &str) -> Result<(String, Option<&'static str>), ToolError> {
    let utf16 = |rest: &[u8], big_endian: bool| {
        let (pairs, dropped) = rest.as_chunks::<2>();
        let units: Vec<u16> = pairs
            .iter()
            .map(|pair| {
                if big_endian {
                    u16::from_be_bytes(*pair)
                } else {
                    u16::from_le_bytes(*pair)
                }
            })
            .collect();
        match String::from_utf16(&units) {
            Ok(text) if dropped.is_empty() => (text, None),
            Ok(text) => (
                text,
                Some("the file ends in a lone byte, which is left out"),
            ),
            Err(_) => (
                String::from_utf16_lossy(&units),
                Some("some of the file is not valid UTF-16; it shows as U+FFFD"),
            ),
        }
    };
    Ok(match bytes.as_slice() {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, false),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, true),
        _ => match String::from_utf8(bytes) {
            // Valid UTF-8 can still be binary (BOM-less UTF-16 of ASCII text is valid UTF-8 full
            // of NULs), so the head is checked for NUL bytes too.
            Ok(text) if text.as_bytes()[..text.len().min(NUL_SCAN_BYTES)].contains(&0) => {
                return Err(ToolError::Invalid(format!("{shown} is a binary file")));
            }
            Ok(text) => (text, None),
            Err(error) if error.as_bytes().contains(&0) => {
                return Err(ToolError::Invalid(format!("{shown} is a binary file")));
            }
            Err(error) => (
                String::from_utf8_lossy(error.as_bytes()).into_owned(),
                Some(
                    "the file is not valid UTF-8; invalid bytes show as U+FFFD. Do not rewrite the file from this text (edit_file will refuse it)",
                ),
            ),
        },
    })
}

/// How often a tool starts again when the file it holds the lock of turned out to be another.
const LOCK_ATTEMPTS: usize = 3;

/// Resolves `path` for writing and takes the lock of the file it names.
///
/// The key comes from a first open; the lock is taken after the permission check, any approval
/// and the hooks (the engine's dispatch runs those first, so a waiting approval holds no lock);
/// and the path is resolved again under the lock. When that names another file (a link was
/// swapped, a folder renamed) the lock is let go and the tool starts again with the right key.
async fn lock_target(workspace: &Workspace, path: &str) -> Result<(PathBuf, FileGuard), ToolError> {
    let io_error = |error: std::io::Error| ToolError::Io(format!("{path}: {error}"));
    for _ in 0..LOCK_ATTEMPTS {
        let full = workspace.resolve_writable(path)?;
        let key = file_locks::key_for(&full).map_err(io_error)?;
        hooks::park("before_lock", &full).await;
        let guard = file_locks::lock(&key).await;
        let again = workspace.resolve_writable(path)?;
        if file_locks::key_for(&again).map_err(io_error)? == key {
            return Ok((again, guard));
        }
    }
    Err(ToolError::Io(format!(
        "{path}: the file keeps changing its place; try again"
    )))
}

/// Opens the file a write was checked for, for reading and writing, without truncating it.
///
/// A link at the last part of the path is never followed (`O_NOFOLLOW`; on Windows the link
/// itself is opened and refused), something other than a regular file is refused, and the
/// path the open handle actually reached must still be a writable place in the workspace, so
/// a link swapped in for the file or for a folder on the way after the checks ran makes the
/// write fail rather than land outside.
pub(crate) async fn open_checked(
    workspace: &Workspace,
    path: &str,
    full: &Path,
    create: bool,
) -> Result<tokio::fs::File, ToolError> {
    let io_error = |error: std::io::Error| ToolError::Io(format!("{path}: {error}"));
    hooks::park("before_write", full).await;
    let mut options = tokio::fs::OpenOptions::new();
    options.read(true).write(true).create(create);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    // FILE_FLAG_OPEN_REPARSE_POINT: a link or junction is opened as itself, not followed.
    options.custom_flags(0x0020_0000);
    let file = options.open(full).await.map_err(|error| {
        if is_link_refusal(&error) {
            ToolError::Invalid(format!("{path}: is a symbolic link; not written"))
        } else {
            io_error(error)
        }
    })?;
    let file = file.into_std().await;
    let metadata = file.metadata().map_err(io_error)?;
    if !metadata.is_file() || is_name_surrogate(&metadata) {
        return Err(ToolError::Invalid(format!(
            "{path}: not a regular file; not written"
        )));
    }
    // Windows: a cloud placeholder or compressed file carries a reparse tag that is not a link;
    // the handle above bypassed the filter driver that serves it, so the write goes through an
    // ordinary handle. The path check below still decides what it reached.
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            let reopened = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(full)
                .map_err(io_error)?;
            if !reopened.metadata().map_err(io_error)?.is_file() {
                return Err(ToolError::Invalid(format!(
                    "{path}: not a regular file; not written"
                )));
            }
            reopened
        } else {
            file
        }
    };
    // A second name for the same file (a hard link a confined command made to a guarded file)
    // is refused: the permission floor ran on this name, not on the other one.
    if has_other_names(&metadata) {
        return Err(ToolError::Invalid(format!(
            "{path}: has more than one hard link; not written"
        )));
    }
    // The checks ran on `full`, which is fully resolved; a handle that reached any other place
    // (a folder swapped for a link after the checks) is refused, because the permission floor
    // never ran on the place reached. Names are compared as the volume compares them: exactly
    // where case matters, so a place whose name differs only in case is another place.
    let reached = file_locks::final_path(&file).map_err(io_error)?;
    if !file_locks::same_place(&reached, full) {
        return Err(ToolError::OutsideWorkspace(path.to_string()));
    }
    // The workspace's own containment and refusal checks run again on the place reached. They
    // only read the path, so no later swap changes their answer.
    workspace.check_resolved(&reached, path, true)?;
    Ok(tokio::fs::File::from_std(file))
}

/// Whether an open failed because the last part of the path is a link `O_NOFOLLOW` refused.
fn is_link_refusal(error: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        error.raw_os_error() == Some(libc::ELOOP)
    }
    #[cfg(not(unix))]
    {
        let _ = error;
        false
    }
}

/// Whether the opened file is a link or junction (Windows opens it as itself, see
/// [`open_checked`]). Only name surrogates count: a cloud file (OneDrive) keeps a reparse
/// attribute while it is an ordinary file, and its writes are fine.
fn is_name_surrogate(metadata: &std::fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}

/// Whether the file has other names (hard links). Not known on Windows, where the std API for
/// the count is unstable; a confined Windows command cannot link into the workspace.
fn has_other_names(metadata: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        metadata.nlink() > 1
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        false
    }
}

/// Replaces everything in an open file with `bytes`.
pub(crate) async fn replace_contents(
    file: &mut tokio::fs::File,
    bytes: &[u8],
    path: &str,
) -> Result<(), ToolError> {
    use tokio::io::AsyncWriteExt;
    let io_error = |error: std::io::Error| ToolError::Io(format!("{path}: {error}"));
    file.set_len(0).await.map_err(io_error)?;
    file.seek(std::io::SeekFrom::Start(0))
        .await
        .map_err(io_error)?;
    file.write_all(bytes).await.map_err(io_error)?;
    file.flush().await.map_err(io_error)?;
    Ok(())
}

async fn modified(file: &tokio::fs::File) -> Option<std::time::SystemTime> {
    file.metadata().await.and_then(|meta| meta.modified()).ok()
}

/// What the open file holds now; the position is left at the start.
async fn stamp_of(file: &mut tokio::fs::File, path: &str) -> Result<Stamp, ToolError> {
    let io_error = |error: std::io::Error| ToolError::Io(format!("{path}: {error}"));
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).await.map_err(io_error)?;
    let now = stamp(&bytes, modified(file).await);
    file.rewind().await.map_err(io_error)?;
    Ok(now)
}

/// Compare a large original with the proposed replacement without retaining another whole copy.
async fn differs_from(file: &mut tokio::fs::File, proposed: &[u8]) -> std::io::Result<bool> {
    let mut buf = vec![0; 64 * 1024];
    for chunk in proposed.chunks(buf.len()) {
        let bytes = &mut buf[..chunk.len()];
        file.read_exact(bytes).await?;
        if bytes != chunk {
            return Ok(true);
        }
    }
    Ok(file.read(&mut buf[..1]).await? != 0)
}

pub(crate) async fn write_file(
    workspace: &Workspace,
    path: &str,
    content: &str,
) -> Result<String, ToolError> {
    if workspace.runtime().is_some() {
        let shown = remote_files::write(workspace, path, content.as_bytes()).await?;
        return Ok(format!("wrote {} bytes to {shown}", content.len()));
    }
    let (full, _lock) = lock_target(workspace, path).await?;
    crate::project_hooks::before_write(&full);
    let existed = tokio::fs::try_exists(&full).await.unwrap_or(false);
    if let Some(parent) = full.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| ToolError::Io(format!("{path}: {error}")))?;
    }
    let mut file = open_checked(workspace, path, &full, true).await?;
    // Compared under the lock the write holds.
    let record = workspace.last_read().zip(file_locks::key_for(&full).ok());
    if let Some((record, key)) = record.as_ref().filter(|_| existed) {
        let now = stamp_of(&mut file, path).await?;
        if let Some(why) = record.stale(key, now, path) {
            return Err(ToolError::Invalid(why));
        }
    }
    let mut changed = None;
    // What the syntax check compares with: nothing for a new file, unknown for one too large.
    let mut before = (!existed).then(String::new);
    // The size first: a large old file is not read only to be found too large to compare.
    let size = file.metadata().await.ok().map(|meta| meta.len());
    let different = if !existed {
        true
    } else if size.is_some_and(|len| len <= MAX_DIFF_BYTES as u64) {
        let mut old = Vec::new();
        file.read_to_end(&mut old)
            .await
            .map_err(|error| ToolError::Io(format!("{path}: {error}")))?;
        changed = changed_lines(&old, content);
        let different = old != content.as_bytes();
        before = String::from_utf8(old).ok();
        different
    } else if size.is_some_and(|len| len != content.len() as u64) {
        true
    } else {
        differs_from(&mut file, content.as_bytes())
            .await
            .unwrap_or(false)
    };
    replace_contents(&mut file, content.as_bytes(), path).await?;
    if different {
        crate::edit_credit::written(&full, crate::edit_credit::Change::Replace, content);
    }
    if let Some((record, key)) = record {
        record.wrote(key, stamp(content.as_bytes(), modified(&file).await));
    }
    let shown = workspace.display(&full);
    let mut out = format!("wrote {} bytes to {shown}", content.len());
    if let Some(changed) = changed {
        let lines = if changed == 1 { "line" } else { "lines" };
        out.push_str(&format!(" ({changed} {lines} changed)"));
    }
    match before {
        Some(before) => Ok(with_syntax_note(out, &shown, &before, content)),
        None => Ok(out),
    }
}

pub(crate) async fn edit_file(
    workspace: &Workspace,
    path: &str,
    old: &str,
    new: &str,
    replace_all: bool,
) -> Result<String, ToolError> {
    if old.is_empty() {
        return Err(ToolError::Invalid("old_string must not be empty".into()));
    }
    if workspace.runtime().is_some() {
        let text = remote_files::read_text(workspace, path).await?;
        let (replaced, places) = replace_matches(&text, old, new, path, replace_all)?;
        let shown = remote_files::write(workspace, path, replaced.as_bytes()).await?;
        let out = edited(&shown, &replaced, &places, replace_all);
        return Ok(with_syntax_note(out, &shown, &text, &replaced));
    }
    let (full, _lock) = lock_target(workspace, path).await?;
    crate::project_hooks::before_write(&full);
    let mut file = open_checked(workspace, path, &full, false).await?;
    // The record moves on only when the agent had seen what it edits, or the edit would hide a
    // change it never saw from a later `write_file`.
    let record = match workspace.last_read().zip(file_locks::key_for(&full).ok()) {
        Some((record, key)) => {
            let now = stamp_of(&mut file, path).await?;
            (record.matches(&key, now) == Some(true)).then_some((record, key))
        }
        None => None,
    };
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .await
        .map_err(|error| ToolError::Io(format!("{path}: {error}")))?;
    let text = String::from_utf8(bytes)
        .map_err(|_| ToolError::Invalid(format!("{path} is not UTF-8 text")))?;
    let (replaced, places) = replace_matches(&text, old, new, path, replace_all)?;
    replace_contents(&mut file, replaced.as_bytes(), path).await?;
    if text != replaced {
        // Ranges are in the result, including CRLF conversions. Only bytes outside them
        // survived from the original. Deleting the entire file leaves zero of both.
        let change = if places.iter().map(|range| range.len()).sum::<usize>() == replaced.len() {
            crate::edit_credit::Change::Replace
        } else {
            crate::edit_credit::Change::Edit(&text)
        };
        crate::edit_credit::written(&full, change, &replaced);
    }
    if let Some((record, key)) = record {
        record.wrote(key, stamp(replaced.as_bytes(), modified(&file).await));
    }
    let shown = workspace.display(&full);
    let out = edited(&shown, &replaced, &places, replace_all);
    Ok(with_syntax_note(out, &shown, &text, &replaced))
}

/// `out` with a last line saying so when the change from `before` to `after` broke the file's
/// syntax. It is below the first line, so [`without_content`] leaves it out.
fn with_syntax_note(mut out: String, shown: &str, before: &str, after: &str) -> String {
    if let Some(note) = syntax_note(shown, before, after) {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&note);
        out.push('\n');
    }
    out
}

/// What a result of `edit_file` or `write_file` says without anything read from the file: the
/// line naming it (with the replacement count), and no count of changed lines. For a caller
/// that may write the file but not read it. Any other result comes back unchanged.
pub fn without_content(result: &str) -> &str {
    if !["edited ", "wrote ", "copied ", "moved "]
        .iter()
        .any(|start| result.starts_with(start))
    {
        return result;
    }
    let first = result.split('\n').next().unwrap_or(result);
    match first.rsplit_once(" (") {
        Some((head, count)) if first.starts_with("wrote ") && count.ends_with(" changed)") => head,
        _ => first,
    }
}

/// The result of an edit: the line naming the file (a replace-all edit says how many places it
/// changed), then the changed regions as `read_file` shows them.
fn edited(shown: &str, text: &str, places: &[Range<usize>], replace_all: bool) -> String {
    let mut out = if replace_all {
        format!("edited {shown} ({} replacements)\n", places.len())
    } else {
        format!("edited {shown}\n")
    };
    out.push_str(&changed_regions(text, places));
    out
}

/// A sorted folder listing as one page of at most [`MAX_LIST_ENTRIES`] entries from `offset`
/// (0-based), with a note on how to continue when there are more.
pub(crate) fn page_listing(shown: &str, entries: &[String], offset: usize) -> String {
    if entries.is_empty() {
        return format!("{shown} is empty");
    }
    let total = entries.len();
    let page: Vec<&str> = entries
        .iter()
        .skip(offset)
        .take(MAX_LIST_ENTRIES)
        .map(String::as_str)
        .collect();
    if page.is_empty() {
        return format!("[no entries past offset {offset} ({total} in all)]");
    }
    let last = offset + page.len();
    let mut out = page.join("\n");
    if last < total {
        out.push_str(&format!(
            "\n[entries {}-{last} of {total}; use offset={last} to see more]",
            offset + 1
        ));
    }
    out
}

pub(crate) async fn list_dir(
    workspace: &Workspace,
    path: &str,
    offset: Option<usize>,
) -> Result<String, ToolError> {
    let offset = offset.unwrap_or(0);
    if workspace.runtime().is_some() {
        return remote_files::list(workspace, path, offset).await;
    }
    let full = workspace.resolve(path)?;
    let mut reader = tokio::fs::read_dir(&full)
        .await
        .map_err(|error| ToolError::Io(format!("{path}: {error}")))?;
    let mut entries = Vec::new();
    while let Some(entry) = reader
        .next_entry()
        .await
        .map_err(|error| ToolError::Io(format!("{path}: {error}")))?
    {
        let is_dir = entry.file_type().await.is_ok_and(|kind| kind.is_dir());
        let name = entry.file_name().to_string_lossy().to_string();
        entries.push(if is_dir { format!("{name}/") } else { name });
    }
    entries.sort();
    let shown = workspace.display(&full);
    crate::hits::record(
        entries
            .iter()
            .skip(offset)
            .map(|name| match shown.as_str() {
                "." | "" => name.clone(),
                shown => format!("{}/{name}", shown.trim_end_matches('/')),
            }),
    );
    Ok(page_listing(&shown, &entries, offset))
}

#[cfg(test)]
mod tests;
