//! Reading one file through a held directory: what is in it decides how it is shown.
//!
//! Only regular files are served. The file is opened without blocking and `fstat`ed before any
//! read, so a pipe, socket or device (a link inside the folder can lead to one) is refused
//! without a read that could wait for ever.

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::Arc;

use base64::Engine;
use cap_std::fs::{Dir, OpenOptions};
use imperium_protocol::methods::{FileContent, FileImage, FileKind};
use imperium_protocol::subagent_result::MAX_REPORT_BYTES;
use sha2::{Digest, Sha256};

use super::{FilesError, names};
use crate::state::DaemonState;

/// Most text bytes in one read.
pub const MAX_TEXT: u64 = 1024 * 1024;
/// The shortest read that always makes progress (the longest UTF-8 character is 4 bytes).
const MIN_TEXT: u64 = 4;
/// Largest image sent whole.
pub const MAX_IMAGE: u64 = 10 * 1024 * 1024;
/// How much of the start decides binary or text.
const SNIFF: usize = 8 * 1024;
/// How much of the start goes into the etag (and is read first).
const ETAG_HEAD: usize = 64 * 1024;

/// The most encoded bytes of a file the editor holds whole.
pub const MAX_EDITABLE: u64 = 4 * 1024 * 1024;

/// Milliseconds since the Unix epoch of a file's modification time (0 when unknown).
pub(super) fn modified_ms(metadata: &cap_std::fs::Metadata) -> u64 {
    metadata
        .modified()
        .ok()
        .map(cap_std::time::SystemTime::into_std)
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

/// Why a paged read is never writable.
const PAGED: &str = "a paged read is not an editable one; read the whole file to edit it";

/// Reads `names` (checked spellings) below `dir`, a page of it.
pub(super) fn read(
    dir: &Dir,
    names: &[&str],
    offset: u64,
    length: u64,
) -> Result<FileContent, FilesError> {
    page(open_for_read(dir, names)?, offset, length, Some(PAGED))
}

fn open_for_read(dir: &Dir, names: &[&str]) -> Result<cap_std::fs::File, FilesError> {
    if names.is_empty() {
        return Err(FilesError::NotAFile);
    }
    let relative: std::path::PathBuf = names.iter().collect();
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        // O_NONBLOCK: opening a FIFO must not wait for a writer. It does nothing to a regular
        // file, and the file is checked below before anything is read.
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    dir.open_with(&relative, &options)
        .map_err(|error| open_error(dir, &relative, &error))
}

fn regular_metadata(file: &cap_std::fs::File) -> Result<cap_std::fs::Metadata, FilesError> {
    let metadata = file.metadata().map_err(FilesError::Io)?;
    if !metadata.is_file() {
        return Err(FilesError::NotAFile);
    }
    Ok(metadata)
}

impl DaemonState {
    /// Reads a report through the same session root guard as a paged file read.
    pub(crate) async fn read_scratch_report(
        &self,
        session_id: &str,
        root: u32,
        name: &str,
    ) -> Result<String, String> {
        let files = self
            .session_files(session_id)
            .map_err(|error| error.to_string())?;
        names::components(name).map_err(|error| error.to_string())?;
        self.record_daemon_folders();
        let service = Arc::clone(&self.files);
        let work = {
            let files = Arc::clone(&files);
            let name = name.to_owned();
            move || {
                let names = names::components(&name)?;
                service.with_root(&files, root, |dir| read_report(dir, &names))
            }
        };
        let (result, rerecorded) = tokio::task::spawn_blocking(work)
            .await
            .map_err(|error| FilesError::Join(error.to_string()).to_string())?
            .map_err(|error| error.to_string())?;
        if rerecorded {
            self.record_root_ids(&files.id, &files.records());
        }
        result.map_err(str::to_owned)
    }
}

type ReportContent = Result<String, &'static str>;

const REPORT_TOO_LARGE: &str = "the referenced result file exceeds 64 KiB";

fn read_report(dir: &Dir, names: &[&str]) -> Result<ReportContent, FilesError> {
    let mut file = open_for_read(dir, names)?;
    if regular_metadata(&file)?.len() > MAX_REPORT_BYTES {
        return Ok(Err(REPORT_TOO_LARGE));
    }
    read_report_body(&mut file)
}

fn read_report_body(file: &mut impl Read) -> Result<ReportContent, FilesError> {
    let bytes = read_up_to(file, MAX_REPORT_BYTES as usize)?;
    // The file can grow after its size is checked. Keep the overflow probe out of the buffer.
    if bytes.len() as u64 == MAX_REPORT_BYTES {
        match file.read_exact(&mut [0]) {
            Ok(()) => return Ok(Err(REPORT_TOO_LARGE)),
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {}
            Err(error) => return Err(FilesError::Io(error)),
        }
    }
    if image_mime(&bytes).is_some() || bytes.contains(&0) {
        return Ok(Err("the referenced result file is not text"));
    }
    Ok(String::from_utf8(bytes)
        .map(|mut text| {
            if text.starts_with('\u{feff}') {
                text.replace_range(..3, "");
            }
            text
        })
        .map_err(|_| "the referenced result file must be valid UTF-8"))
}

/// A page of an open file. `refusal` says why a save of it would be refused; the reason of a file
/// that is not text, or not editable text, is found here.
fn page(
    mut file: cap_std::fs::File,
    offset: u64,
    length: u64,
    refusal: Option<&str>,
) -> Result<FileContent, FilesError> {
    let metadata = regular_metadata(&file)?;
    let size = metadata.len();
    let modified_ms = modified_ms(&metadata);
    let file_id = super::open::identity_of(&metadata).ok();
    let head = read_up_to(&mut file, ETAG_HEAD)?;
    let etag = etag(size, modified_ms, &head);
    let whole = |kind, note: Option<String>| FileContent {
        kind,
        size,
        modified_ms,
        etag: etag.clone(),
        encoding: None,
        text: None,
        offset: 0,
        next_offset: None,
        note,
        image: None,
        hash: None,
        file_id: file_id.clone(),
        bom: None,
        eol: None,
        eol_majority: None,
        writable: false,
        write_refusal: Some(
            refusal
                .unwrap_or("this file is not text the editor can save")
                .to_owned(),
        ),
        needs: None,
        project_trusted: None,
    };

    if let Some(mime) = image_mime(&head) {
        if size > MAX_IMAGE {
            return Ok(whole(
                FileKind::Binary,
                Some(format!(
                    "an image of {} MiB; images over 10 MiB are not shown",
                    size.div_ceil(1024 * 1024)
                )),
            ));
        }
        // The file may have grown since it was measured: never read past the limit.
        let Some(bytes) = read_image(&mut file, head)? else {
            return Ok(whole(
                FileKind::Binary,
                Some("an image over 10 MiB; images that large are not shown".to_owned()),
            ));
        };
        let mut content = whole(FileKind::Image, None);
        content.write_refusal = Some("an image is not edited here".to_owned());
        content.image = Some(FileImage {
            mime: mime.to_owned(),
            data: base64::engine::general_purpose::STANDARD.encode(&bytes),
        });
        return Ok(content);
    }

    let encoding = Encoding::of(&head);
    if !encoding.wide() && head[..head.len().min(SNIFF)].contains(&0) {
        let mut content = whole(FileKind::Binary, Some("a binary file".to_owned()));
        content.write_refusal = Some("a binary file is not edited here".to_owned());
        return Ok(content);
    }
    let length = length.clamp(MIN_TEXT, MAX_TEXT);
    let bom = encoding.bom_len();
    let mut start = offset.max(bom).min(size);
    if encoding.wide() {
        start = (start + start % 2).min(size);
    }
    file.seek(SeekFrom::Start(start)).map_err(FilesError::Io)?;
    let want = usize::try_from(length.min(size - start)).unwrap_or(usize::MAX);
    let bytes = read_up_to(&mut file, want)?;
    let at_end = start + bytes.len() as u64 >= size;
    let decoded = encoding.decode(&bytes, offset > 0, at_end);
    let first = start + decoded.skipped as u64;
    let end = first + decoded.consumed as u64;
    let mut content = whole(
        FileKind::Text,
        decoded.invalid.then(|| encoding.invalid_note()),
    );
    content.encoding = Some(encoding.name().to_owned());
    content.text = Some(decoded.text);
    content.offset = first;
    content.next_offset = (end < size).then_some(end);
    Ok(content)
}

/// The editable read: a text file of at most [`MAX_EDITABLE`] encoded bytes, read whole from
/// the one open handle, with the SHA-256 of exactly the bytes read. Anything else is served as
/// the first page, with the reason it cannot be saved.
pub(super) fn read_whole(
    mut opened: super::judge::Opened,
    verdict: &super::judge::Verdict,
) -> Result<FileContent, FilesError> {
    let mut file = opened.file.take().ok_or(FilesError::Missing)?;
    let bytes = read_up_to(
        &mut file,
        usize::try_from(MAX_EDITABLE + 1).unwrap_or(usize::MAX),
    )?;
    let metadata = file.metadata().map_err(FilesError::Io)?;
    let head = &bytes[..bytes.len().min(ETAG_HEAD)];
    let encoding = Encoding::of(head);
    let editable_shape = bytes.len() as u64 <= MAX_EDITABLE
        && image_mime(head).is_none()
        && (encoding.wide() || !head[..head.len().min(SNIFF)].contains(&0));
    if !editable_shape {
        // Too large, or not text: the first page, whose own checks give the kind.
        file.seek(SeekFrom::Start(0)).map_err(FilesError::Io)?;
        let reason = if bytes.len() as u64 > MAX_EDITABLE {
            "the file is over 4 MiB; larger files are shown read-only"
        } else {
            "this file is not text the editor can save"
        };
        let mut content = page(file, 0, MAX_TEXT, Some(reason))?;
        if content.kind == FileKind::Text {
            content.write_refusal = Some(reason.to_owned());
        }
        return Ok(content);
    }
    let bom = encoding.bom_len() as usize;
    let decoded = encoding.decode(&bytes[bom.min(bytes.len())..], false, true);
    let size = metadata.len();
    let modified = modified_ms(&metadata);
    let mut hash = Sha256::new();
    hash.update(&bytes);
    let hash = hex(&hash.finalize());
    let (eol, majority) = line_endings(&decoded.text);
    let (writable, refusal) = match (&verdict.refusal, decoded.invalid) {
        (Some(why), _) => (false, Some(why.clone())),
        (None, true) => (
            false,
            Some(format!(
                "the file is not valid {}; it is shown read-only so a save cannot change its bytes",
                if encoding.wide() { "UTF-16" } else { "UTF-8" }
            )),
        ),
        (None, false) => (true, None),
    };
    Ok(FileContent {
        kind: FileKind::Text,
        size,
        modified_ms: modified,
        etag: etag(size, modified, head),
        encoding: Some(encoding.name().to_owned()),
        text: Some(decoded.text),
        offset: 0,
        next_offset: None,
        note: decoded.invalid.then(|| encoding.invalid_note()),
        image: None,
        hash: Some(hash),
        file_id: super::open::identity_of(&metadata).ok(),
        bom: Some(bom > 0),
        eol: Some(eol.to_owned()),
        eol_majority: majority.map(str::to_owned),
        writable,
        write_refusal: refusal,
        needs: verdict.needs,
        project_trusted: None,
    })
}

/// The SHA-256 of a whole file read from the start, for `files.stat`; `None` when it is over
/// [`MAX_EDITABLE`] bytes.
pub(super) fn hash_of(file: &mut cap_std::fs::File) -> Result<Option<String>, FilesError> {
    let bytes = read_up_to(
        file,
        usize::try_from(MAX_EDITABLE + 1).unwrap_or(usize::MAX),
    )?;
    if bytes.len() as u64 > MAX_EDITABLE {
        return Ok(None);
    }
    let mut hash = Sha256::new();
    hash.update(&bytes);
    Ok(Some(hex(&hash.finalize())))
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
}

/// The line endings of a text: `lf`, `crlf`, `mixed` (any lone CR is mixed) or `none`, and for
/// `mixed` the ending most lines have.
fn line_endings(text: &str) -> (&'static str, Option<&'static str>) {
    let (mut lf, mut crlf, mut lone_cr) = (0usize, 0usize, 0usize);
    let mut chars = text.chars().peekable();
    while let Some(letter) = chars.next() {
        match letter {
            '\n' => lf += 1,
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                    crlf += 1;
                } else {
                    lone_cr += 1;
                }
            }
            _ => {}
        }
    }
    match (lf, crlf, lone_cr) {
        (0, 0, 0) => ("none", None),
        (_, 0, 0) => ("lf", None),
        (0, _, 0) => ("crlf", None),
        _ => ("mixed", Some(if crlf > lf { "crlf" } else { "lf" })),
    }
}

/// The rest of an image after its `head`, or `None` when it is over [`MAX_IMAGE`] bytes in all.
fn read_image(file: &mut impl Read, head: Vec<u8>) -> Result<Option<Vec<u8>>, FilesError> {
    let mut bytes = head;
    let room = (MAX_IMAGE + 1).saturating_sub(bytes.len() as u64);
    file.take(room)
        .read_to_end(&mut bytes)
        .map_err(FilesError::Io)?;
    Ok((bytes.len() as u64 <= MAX_IMAGE).then_some(bytes))
}

/// The words for a failed open.
pub(super) fn open_error(dir: &Dir, relative: &std::path::Path, error: &io::Error) -> FilesError {
    match error.kind() {
        io::ErrorKind::NotFound => FilesError::Missing,
        // cap-std's answer to a link that leaves the folder.
        io::ErrorKind::PermissionDenied if error.to_string().contains("outside") => {
            FilesError::Outside
        }
        // Windows refuses to open a folder as a file.
        _ if dir.metadata(relative).is_ok_and(|found| found.is_dir()) => FilesError::NotAFile,
        _ => FilesError::Open(error.to_string()),
    }
}

/// Reads until `limit` bytes or the end of the file.
fn read_up_to(file: &mut impl Read, limit: usize) -> Result<Vec<u8>, FilesError> {
    let mut bytes = Vec::with_capacity(limit.min(ETAG_HEAD));
    file.take(limit as u64)
        .read_to_end(&mut bytes)
        .map_err(FilesError::Io)?;
    Ok(bytes)
}

/// Size, modification time and a hash of the first 64 KiB.
fn etag(size: u64, modified_ms: u64, head: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(size.to_le_bytes());
    hash.update(modified_ms.to_le_bytes());
    hash.update(&head[..head.len().min(ETAG_HEAD)]);
    let digest = hash.finalize();
    let mut text = String::with_capacity(16);
    for byte in &digest[..8] {
        text.push_str(&format!("{byte:02x}"));
    }
    format!("{size:x}-{modified_ms:x}-{text}")
}

/// The picture format a file starts with, if it is one the pane shows.
fn image_mime(head: &[u8]) -> Option<&'static str> {
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if head.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        Some("image/webp")
    } else if is_bmp(head) {
        Some("image/bmp")
    } else if is_ico(head) {
        Some("image/x-icon")
    } else {
        None
    }
}

/// `BM`, the file size, two reserved words that are zero, the pixel offset and a known size of
/// the info header: more than two letters, so a text file that starts with "BM" is not one.
fn is_bmp(head: &[u8]) -> bool {
    head.len() >= 18
        && head.starts_with(b"BM")
        && head[6..10] == [0, 0, 0, 0]
        && matches!(
            u32::from_le_bytes([head[14], head[15], head[16], head[17]]),
            12 | 40 | 52 | 56 | 64 | 108 | 124
        )
}

/// `00 00 01 00`, the number of pictures and, for the first, a directory entry with its reserved
/// byte zero and one colour plane at most.
fn is_ico(head: &[u8]) -> bool {
    head.len() >= 22
        && head[..4] == [0, 0, 1, 0]
        && u16::from_le_bytes([head[4], head[5]]) >= 1
        && head[9] == 0
        && matches!(u16::from_le_bytes([head[10], head[11]]), 0 | 1)
}

/// How a text file's bytes are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Utf8,
    /// UTF-8 with a byte-order mark, which is not part of the text.
    Utf8Bom,
    Utf16Le,
    Utf16Be,
}

/// A chunk of text decoded.
struct Decoded {
    text: String,
    /// Bytes skipped at the start (the rest of a character the offset fell inside).
    skipped: usize,
    /// Bytes of the chunk the text stands for.
    consumed: usize,
    invalid: bool,
}

impl Encoding {
    fn of(head: &[u8]) -> Self {
        if head.starts_with(&[0xef, 0xbb, 0xbf]) {
            Self::Utf8Bom
        } else if head.starts_with(&[0xff, 0xfe]) {
            Self::Utf16Le
        } else if head.starts_with(&[0xfe, 0xff]) {
            Self::Utf16Be
        } else {
            Self::Utf8
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Utf8 | Self::Utf8Bom => "utf-8",
            Self::Utf16Le => "utf-16le",
            Self::Utf16Be => "utf-16be",
        }
    }

    fn bom_len(self) -> u64 {
        match self {
            Self::Utf8 => 0,
            Self::Utf8Bom => 3,
            Self::Utf16Le | Self::Utf16Be => 2,
        }
    }

    fn wide(self) -> bool {
        matches!(self, Self::Utf16Le | Self::Utf16Be)
    }

    fn invalid_note(self) -> String {
        format!(
            "some bytes are not valid {}; they are shown as U+FFFD",
            if self.wide() { "UTF-16" } else { "UTF-8" }
        )
    }

    /// `bytes` as text. `mid` says the read may start inside a character (an offset was given).
    /// A character cut off at the end is left for the next read unless the file ends there.
    fn decode(self, bytes: &[u8], mid: bool, at_end: bool) -> Decoded {
        if self.wide() {
            return self.decode_wide(bytes, at_end);
        }
        let skipped = if mid {
            bytes
                .iter()
                .take(3)
                .take_while(|byte| **byte & 0xc0 == 0x80)
                .count()
        } else {
            0
        };
        let mut text = String::with_capacity(bytes.len());
        let mut invalid = false;
        let mut at = skipped;
        while at < bytes.len() {
            match std::str::from_utf8(&bytes[at..]) {
                Ok(valid) => {
                    text.push_str(valid);
                    at = bytes.len();
                }
                Err(error) => {
                    let good = error.valid_up_to();
                    text.push_str(std::str::from_utf8(&bytes[at..at + good]).unwrap_or_default());
                    at += good;
                    match error.error_len() {
                        Some(bad) => {
                            text.push('\u{fffd}');
                            invalid = true;
                            at += bad;
                        }
                        None if at_end => {
                            text.push('\u{fffd}');
                            invalid = true;
                            at = bytes.len();
                        }
                        None => break,
                    }
                }
            }
        }
        Decoded {
            text,
            skipped,
            consumed: at - skipped,
            invalid,
        }
    }

    fn decode_wide(self, bytes: &[u8], at_end: bool) -> Decoded {
        let le = self == Self::Utf16Le;
        let whole = bytes.len() - bytes.len() % 2;
        let mut units: Vec<u16> = bytes[..whole]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                if le {
                    u16::from_le_bytes([pair[0], pair[1]])
                } else {
                    u16::from_be_bytes([pair[0], pair[1]])
                }
            })
            .collect();
        let mut invalid = false;
        let mut consumed = whole;
        // A pair cut in two at the end waits for the next read.
        if !at_end
            && units
                .last()
                .is_some_and(|unit| (0xd800..0xdc00).contains(unit))
        {
            units.pop();
            consumed -= 2;
        } else if at_end && bytes.len() % 2 == 1 {
            invalid = true;
            consumed = bytes.len();
        }
        let mut text = String::with_capacity(units.len());
        for unit in char::decode_utf16(units) {
            text.push(unit.unwrap_or_else(|_| {
                invalid = true;
                '\u{fffd}'
            }));
        }
        if at_end && bytes.len() % 2 == 1 {
            text.push('\u{fffd}');
        }
        Decoded {
            text,
            skipped: 0,
            consumed,
            invalid,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_character_cut_at_the_end_waits_for_the_next_read() {
        // "é" is c3 a9: only c3 is in this chunk.
        let decoded = Encoding::Utf8.decode(b"ab\xc3", false, false);
        assert_eq!((decoded.text.as_str(), decoded.consumed), ("ab", 2));
        let decoded = Encoding::Utf8.decode(b"ab\xc3", false, true);
        assert_eq!(decoded.text, "ab\u{fffd}");
        assert!(decoded.invalid);
    }

    #[test]
    fn an_offset_inside_a_character_starts_at_the_next_one() {
        let decoded = Encoding::Utf8.decode("é!".as_bytes().get(1..).unwrap(), true, true);
        assert_eq!((decoded.text.as_str(), decoded.skipped), ("!", 1));
        assert!(!decoded.invalid);
    }

    #[test]
    fn invalid_bytes_in_the_middle_are_replaced() {
        let decoded = Encoding::Utf8.decode(b"a\xffb", false, true);
        assert_eq!(decoded.text, "a\u{fffd}b");
        assert!(decoded.invalid);
    }

    #[test]
    fn utf16_pairs_are_not_split() {
        // U+1F600 is d83d de00; only the first half is in this chunk.
        let bytes = [b'a', 0, 0x3d, 0xd8];
        let decoded = Encoding::Utf16Le.decode(&bytes, false, false);
        assert_eq!((decoded.text.as_str(), decoded.consumed), ("a", 2));
        let decoded = Encoding::Utf16Be.decode(&[0, b'a', 0xd8, 0x3d, 0xde, 0x00], false, true);
        assert_eq!(decoded.text, "a\u{1f600}");
    }

    #[test]
    fn an_image_that_grew_past_the_limit_is_not_read_whole() {
        let size = MAX_IMAGE;
        let mut over = std::io::repeat(7).take(size + 1000);
        assert!(read_image(&mut over, vec![1; 100]).unwrap().is_none());
        let mut exact = std::io::repeat(7).take(size - 100);
        let bytes = read_image(&mut exact, vec![1; 100]).unwrap().unwrap();
        assert_eq!(bytes.len() as u64, size);
    }

    #[test]
    fn report_limit_is_inclusive_and_rejects_oversize_images() {
        let scratch = tempfile::tempdir().unwrap();
        let dir = Dir::open_ambient_dir(scratch.path(), cap_std::ambient_authority()).unwrap();
        let mut file = dir.create("report.md").unwrap();
        io::copy(&mut io::repeat(b'x').take(MAX_REPORT_BYTES), &mut file).unwrap();
        drop(file);
        let report = read_report(&dir, &["report.md"]).unwrap().unwrap();
        assert_eq!(report.len() as u64, MAX_REPORT_BYTES);
        assert!(report.bytes().all(|byte| byte == b'x'));

        dir.write("image.md", b"GIF89a").unwrap();
        let mut options = OpenOptions::new();
        options.write(true);
        dir.open_with("image.md", &options)
            .unwrap()
            .set_len(MAX_REPORT_BYTES + 1)
            .unwrap();
        assert_eq!(
            read_report(&dir, &["image.md"]).unwrap(),
            Err(REPORT_TOO_LARGE)
        );
    }

    #[test]
    fn report_read_checks_for_growth_past_the_limit() {
        let mut source = io::repeat(b'x').take(MAX_REPORT_BYTES + 2);
        assert_eq!(
            read_report_body(&mut source).unwrap(),
            Err(REPORT_TOO_LARGE)
        );
        assert_eq!(source.limit(), 1);
    }

    #[test]
    fn reports_require_utf8_text() {
        let mut utf8 = b"\xef\xbb\xbfvalid".as_slice();
        assert_eq!(read_report_body(&mut utf8).unwrap().unwrap(), "valid");
        for invalid in [
            b"\xffbad".as_slice(),
            b"\xff\xfeh\0",
            b"binary\0",
            b"GIF89a",
        ] {
            let mut source = invalid;
            assert!(read_report_body(&mut source).unwrap().is_err());
        }
    }

    #[test]
    fn only_real_headers_are_images() {
        assert_eq!(image_mime(b"\x89PNG\r\n\x1a\nrest"), Some("image/png"));
        assert_eq!(image_mime(b"BMW is a car maker."), None);
        assert_eq!(image_mime(b"just text"), None);
        let mut ico = vec![0, 0, 1, 0, 1, 0, 16, 16, 0, 0, 1, 0, 32, 0];
        ico.resize(22, 0);
        assert_eq!(image_mime(&ico), Some("image/x-icon"));
    }
}
