//! Reading PDFs: their text, their JPEG images, and drawing the pages that have neither so a
//! vision model can see them.
//!
//! The file is untrusted and the parser and renderer can be neither interrupted nor given a
//! memory budget: they decode streams whole, and nested forms can make a small file take for
//! ever. So all of it happens in a child process, this program started again, held to
//! [`MEMORY_BYTES`] by a cap unit and stopped after [`TIME_LIMIT`]. What was finished by then is
//! kept. A crash, a stack overflow or an abort on a huge allocation ends the child only.

use std::io::{Read, Write};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;

use imperium_limits::{Caps, Class, Config, Launcher, Limits, UnitSpec};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::attachments::PDF_TEXT_CHARS;

/// The hidden first argument that makes a program draw pages instead of running.
pub const DRAW_ARGUMENT: &str = "__draw-pdf-pages";
/// The hidden first argument that makes a program extract a PDF's text.
const TEXT_ARGUMENT: &str = "__read-pdf-text";
/// The hidden first argument that makes a program list a PDF's page images.
const SCAN_ARGUMENT: &str = "__scan-pdf-pages";
/// Extracted text kept: more than [`PDF_TEXT_CHARS`] characters, whatever their width.
const TEXT_BYTES: usize = PDF_TEXT_CHARS * 4 + 4096;
/// The most a scan sends back.
const SCAN_BYTES: usize = 256 * 1024 * 1024;
/// Wall time for one step on one file.
pub const TIME_LIMIT: Duration = Duration::from_secs(10);
/// Memory the drawing process may use.
pub const MEMORY_BYTES: u64 = 768 * 1024 * 1024;
/// Longest side of a drawn page, in pixels.
pub const LONG_SIDE: u16 = 1568;
/// The largest drawn page that is kept.
pub const IMAGE_BYTES: usize = 5 * 1000 * 1000;
/// The longest side a PDF page may declare, in points (the format's own limit).
const PAGE_POINTS: f32 = 14_400.0;
/// Small pages are not enlarged more than this.
const MAX_SCALE: f32 = 3.0;

static PROGRAM: OnceLock<PathBuf> = OnceLock::new();

/// Why no pages were drawn.
#[derive(Debug, thiserror::Error)]
pub enum DrawError {
    #[error("this program cannot draw PDF pages")]
    Unavailable,
    #[error("the drawing process could not be run: {0}")]
    Process(String),
    #[error("drawing took longer than {} seconds", TIME_LIMIT.as_secs())]
    TooSlow,
    #[error("the renderer could not draw them")]
    Failed,
}

/// Call first in `main`. When the process was started to draw pages this draws them and
/// returns the exit code to leave with; otherwise it records that this program can be started
/// again for drawing and returns `None`.
pub fn serve_page_drawing() -> Option<i32> {
    let mut arguments = std::env::args_os().skip(1);
    if let Some(first) = arguments.next() {
        let numbers = || -> Vec<usize> {
            arguments
                .filter_map(|number| number.to_str()?.parse().ok())
                .collect()
        };
        if first == DRAW_ARGUMENT {
            return Some(draw_from_stdin(&numbers()));
        }
        if first == TEXT_ARGUMENT {
            return Some(from_stdin(write_text));
        }
        if first == SCAN_ARGUMENT {
            let limit = numbers().first().copied().unwrap_or(0);
            return Some(from_stdin(|bytes, out| write_scan(bytes, limit, out)));
        }
    }
    if let Ok(program) = std::env::current_exe() {
        set_draw_program(&program);
    }
    None
}

/// The program started to draw pages: one whose `main` begins with [`serve_page_drawing`].
/// The first call wins.
pub fn set_draw_program(program: &Path) {
    let _ = PROGRAM.set(program.to_path_buf());
}

/// The child: the PDF on stdin, and for each drawn page on stdout its number and PNG length
/// (both little-endian `u32`) then the PNG.
fn draw_from_stdin(pages: &[usize]) -> i32 {
    let mut bytes = Vec::new();
    if std::io::stdin().lock().read_to_end(&mut bytes).is_err() {
        return 1;
    }
    let Ok(Ok(pdf)) = std::panic::catch_unwind(|| hayro::hayro_syntax::Pdf::new(bytes)) else {
        return 1;
    };
    let mut out = std::io::stdout().lock();
    for &number in pages {
        let drawn = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let page = pdf.pages().get(number.checked_sub(1)?)?;
            draw_page(page)
        }));
        let Ok(Some(png)) = drawn else { continue };
        let (Ok(number), Ok(length)) = (u32::try_from(number), u32::try_from(png.len())) else {
            continue;
        };
        let written = out
            .write_all(&number.to_le_bytes())
            .and_then(|()| out.write_all(&length.to_le_bytes()))
            .and_then(|()| out.write_all(&png))
            .and_then(|()| out.flush());
        if written.is_err() {
            return 1;
        }
    }
    0
}

/// A reading child: the PDF on stdin, what `write` makes of it on stdout.
fn from_stdin(write: impl FnOnce(&[u8], &mut dyn Write) -> std::io::Result<()>) -> i32 {
    let mut bytes = Vec::new();
    if std::io::stdin().lock().read_to_end(&mut bytes).is_err() {
        return 1;
    }
    i32::from(write(&bytes, &mut std::io::stdout().lock()).is_err())
}

/// Ends the text when every page wanted was read; UTF-8 never holds it.
const TEXT_END: u8 = 0xFF;

/// The page count (`u32::MAX` when unknown), then 1, the text and [`TEXT_END`], or 0 when no
/// page could be read. The count and each page's text are sent as they are ready, so they
/// survive a later page that never ends.
fn write_text(bytes: &[u8], out: &mut dyn Write) -> std::io::Result<()> {
    let document = std::panic::catch_unwind(|| {
        let mut document = pdf_extract::Document::load_mem(bytes).ok()?;
        // As `extract_text_from_mem` does: many files are encrypted with an empty password.
        if document.is_encrypted() {
            document.decrypt("").ok()?;
        }
        Some(document)
    })
    .ok()
    .flatten();
    let numbers: Vec<u32> = document
        .as_ref()
        .and_then(|document| {
            std::panic::catch_unwind(AssertUnwindSafe(|| {
                document.get_pages().into_keys().collect()
            }))
            .ok()
        })
        .unwrap_or_default();
    let pages = document
        .as_ref()
        .and_then(|_| u32::try_from(numbers.len()).ok());
    out.write_all(&pages.unwrap_or(u32::MAX).to_le_bytes())?;
    out.flush()?;
    let Some(document) = document else {
        out.write_all(&[0])?;
        return out.flush();
    };
    let mut started = false;
    let mut left = TEXT_BYTES;
    for number in &numbers {
        if left == 0 {
            break;
        }
        let Some(text) = page_text(&document, *number) else {
            continue;
        };
        if !started {
            out.write_all(&[1])?;
            started = true;
        }
        let cut = text.floor_char_boundary(left);
        // A page that does not fit ends the text.
        left = if cut < text.len() { 0 } else { left - cut };
        out.write_all(&text.as_bytes()[..cut])?;
        out.flush()?;
    }
    if started || numbers.is_empty() {
        if !started {
            out.write_all(&[1])?;
        }
        out.write_all(&[TEXT_END])?;
    } else {
        out.write_all(&[0])?;
    }
    out.flush()
}

/// The text of one page; `None` when it cannot be read.
fn page_text(document: &pdf_extract::Document, number: u32) -> Option<String> {
    std::panic::catch_unwind(AssertUnwindSafe(|| {
        let mut text = String::new();
        let mut output = pdf_extract::PlainTextOutput::new(&mut text);
        pdf_extract::output_doc_page(document, &mut output, number)
            .ok()
            .map(|()| text)
    }))
    .ok()
    .flatten()
}

/// Up to `limit` frames in page order, each a page number, a length and a JPEG embedded in the
/// page, or length 0 for a page to draw. A frame for page 0 ends a complete list.
fn write_scan(bytes: &[u8], limit: usize, out: &mut dyn Write) -> std::io::Result<()> {
    let mut frame = |number: u32, body: &[u8]| {
        let length = u32::try_from(body.len()).map_err(std::io::Error::other)?;
        out.write_all(&number.to_le_bytes())?;
        out.write_all(&length.to_le_bytes())?;
        out.write_all(body)?;
        out.flush()
    };
    if let Ok(document) = pdf_extract::Document::load_mem(bytes) {
        let mut found = 0;
        for (number, page) in document.get_pages() {
            if found >= limit {
                break;
            }
            let jpegs = jpeg_images(&document, page, limit - found);
            for jpeg in &jpegs {
                frame(number, jpeg)?;
            }
            found += jpegs.len();
            if jpegs.is_empty() && !has_text(&document, number) {
                frame(number, &[])?;
                found += 1;
            }
        }
    }
    frame(0, &[])
}

/// Whether text can be extracted from a page (numbered from 1). The extractor panics on some
/// malformed pages; those count as having none.
fn has_text(document: &pdf_extract::Document, number: u32) -> bool {
    page_text(document, number).is_some_and(|text| !text.trim().is_empty())
}

/// Up to `limit` JPEG images of one page. Images in other encodings are left to the drawing.
fn jpeg_images(
    document: &pdf_extract::Document,
    page: pdf_extract::ObjectId,
    limit: usize,
) -> Vec<&[u8]> {
    let Ok(found) = document.get_page_images(page) else {
        return Vec::new();
    };
    found
        .into_iter()
        .filter(|image| {
            image
                .filters
                .as_ref()
                .is_some_and(|filters| filters.len() == 1 && filters[0] == "DCTDecode")
        })
        .map(|image| image.content)
        .take(limit)
        .collect()
}

/// The text and page count of a PDF, as `write_text` sends them.
pub(crate) fn read_text(bytes: &[u8]) -> (Option<String>, Option<usize>) {
    let arguments = [TEXT_ARGUMENT.to_string()];
    let Ok((output, in_time)) = exchange(&arguments, bytes, TEXT_BYTES + 6, write_text) else {
        return (None, None);
    };
    let Some((pages, rest)) = output.split_first_chunk::<4>() else {
        return (None, None);
    };
    let pages = u32::from_le_bytes(*pages);
    let text = match rest.split_first() {
        Some((1, sent)) => match sent.split_last() {
            Some((&TEXT_END, text)) => Some(String::from_utf8_lossy(text).into_owned()),
            // Cut short: what was read is kept and the reader is told. Nothing but blank
            // pages is not a PDF without text.
            _ => {
                let mut text = String::from_utf8_lossy(sent).into_owned();
                let why = if in_time {
                    "a later page could not be read".to_string()
                } else {
                    format!("reading took longer than {} seconds", TIME_LIMIT.as_secs())
                };
                (!text.trim().is_empty()).then(|| {
                    text.push_str(&format!("\n[The text stops here: {why}.]"));
                    text
                })
            }
        },
        _ => None,
    };
    (text, (pages != u32::MAX).then_some(pages as usize))
}

/// The page images of a PDF in order: a page number with its JPEG, or with nothing for a page
/// to draw. A list cut short is returned as far as it got; with nothing in it, that is an error.
#[allow(clippy::type_complexity)]
pub(crate) fn scan_pages(
    bytes: &[u8],
    limit: usize,
) -> Result<Vec<(usize, Option<Vec<u8>>)>, DrawError> {
    let arguments = [SCAN_ARGUMENT.to_string(), limit.to_string()];
    let most = bytes
        .len()
        .saturating_add(8)
        .saturating_mul(limit.saturating_add(1))
        .min(SCAN_BYTES);
    let (output, in_time) = exchange(&arguments, bytes, most, |bytes, out| {
        write_scan(bytes, limit, out)
    })?;
    let mut slots = Vec::new();
    for (number, body) in frames(&output) {
        if number == 0 {
            return Ok(slots);
        }
        if slots.len() < limit {
            slots.push((number, (!body.is_empty()).then(|| body.to_vec())));
        }
    }
    match (slots.is_empty(), in_time) {
        (false, _) => Ok(slots),
        (true, false) => Err(DrawError::TooSlow),
        (true, true) => Err(DrawError::Failed),
    }
}

/// The scale a page of this size is drawn at to fit `long_side`; `None` for a size no real
/// page has, checked before anything is allocated for it.
fn scale_for(width: f32, height: f32, long_side: u16) -> Option<f32> {
    let sane = |side: f32| side.is_finite() && (1.0..=PAGE_POINTS).contains(&side);
    if !sane(width) || !sane(height) {
        return None;
    }
    Some((f32::from(long_side) / width.max(height)).min(MAX_SCALE))
}

/// One page as a PNG; `None` when its size is absurd, it comes out blank or it stays too big.
fn draw_page(page: &hayro::hayro_syntax::page::Page<'_>) -> Option<Vec<u8>> {
    let (width, height) = page.render_dimensions();
    // A noisy page can pass the size limit at full size, so try smaller once.
    for long_side in [LONG_SIDE, LONG_SIDE / 2] {
        let scale = scale_for(width, height, long_side)?;
        let pixmap = hayro::render(
            page,
            &hayro::RenderCache::new(),
            &hayro::hayro_interpret::InterpreterSettings::default(),
            &hayro::RenderSettings::default(),
            &hayro::PixmapSettings {
                x_scale: scale,
                y_scale: scale,
                bg_color: hayro::vello_cpu::color::palette::css::WHITE,
            },
        );
        let pixels = pixmap.data_as_u8_slice();
        if pixels.iter().all(|&channel| channel == u8::MAX) {
            return None;
        }
        let png = pixmap.into_png().ok()?;
        if png.len() <= IMAGE_BYTES {
            return Some(png);
        }
    }
    None
}

/// Runs a child of this program with `arguments` on `bytes` and returns at most `most` bytes
/// of its output, and whether it ended within [`TIME_LIMIT`]. Blocking: run it off the async
/// runtime. `in_process` stands in for the child in this crate's own unit tests, which have no
/// program to start.
fn exchange(
    arguments: &[String],
    bytes: &[u8],
    most: usize,
    in_process: impl FnOnce(&[u8], &mut dyn Write) -> std::io::Result<()>,
) -> Result<(Vec<u8>, bool), DrawError> {
    let Some(program) = PROGRAM.get() else {
        if cfg!(test) {
            let mut output = Vec::new();
            in_process(bytes, &mut output).map_err(|_| DrawError::Failed)?;
            return Ok((output, true));
        }
        return Err(DrawError::Unavailable);
    };
    // A thread of its own: the caller may or may not be inside a runtime.
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|error| DrawError::Process(error.to_string()))?
                    .block_on(run_child(program, arguments, bytes, most))
            })
            .join()
            .unwrap_or(Err(DrawError::Failed))
    })
}

/// Draws the numbered pages (from 1) of a PDF, at most `count` of them given as `pages`, and
/// returns each drawn one with its number. Blocking: run it off the async runtime.
pub fn draw_pages(bytes: &[u8], pages: &[usize]) -> Result<Vec<(usize, Vec<u8>)>, DrawError> {
    let mut arguments = vec![DRAW_ARGUMENT.to_string()];
    arguments.extend(pages.iter().map(ToString::to_string));
    let most = pages.len() * (IMAGE_BYTES + 8);
    // No unit test draws without a program.
    let (output, in_time) = exchange(&arguments, bytes, most, |_, _| {
        Err(std::io::ErrorKind::Unsupported.into())
    })?;
    let drawn: Vec<(usize, Vec<u8>)> = frames(&output)
        .into_iter()
        .filter(|(number, png)| png.len() <= IMAGE_BYTES && pages.contains(number))
        .map(|(number, png)| (number, png.to_vec()))
        .collect();
    match (drawn.is_empty(), in_time) {
        (false, _) => Ok(drawn),
        (true, false) => Err(DrawError::TooSlow),
        (true, true) => Err(DrawError::Failed),
    }
}

async fn run_child(
    program: &Path,
    arguments: &[String],
    bytes: &[u8],
    most: usize,
) -> Result<(Vec<u8>, bool), DrawError> {
    let process = |error: &dyn std::fmt::Display| DrawError::Process(error.to_string());
    let limits = Limits::new(Config {
        launcher: Some(Launcher {
            program: program.to_path_buf(),
            args: vec!["limit".into()],
        }),
        ..Config::default()
    })
    .map_err(|error| process(&error))?;
    let spec = UnitSpec {
        class: Class::Internal,
        caps: Caps {
            memory_bytes: Some(MEMORY_BYTES),
            processes: Some(1),
            ..Caps::default()
        },
        session: None,
        label: "PDF reading".into(),
    };
    let mut command = limits
        .command(spec, program)
        .map_err(|error| process(&error))?;
    command
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut unit = command.spawn().map_err(|error| process(&error))?;
    let (Some(mut stdin), Some(stdout)) = (unit.stdin.take(), unit.stdout.take()) else {
        return Err(DrawError::Failed);
    };
    let mut output = Vec::new();
    let exchange = async {
        // A child that dies early closes the pipe; what it wrote is still read.
        let send = async move {
            let _ = stdin.write_all(bytes).await;
            drop(stdin);
        };
        let mut limited = stdout.take(most as u64);
        let receive = limited.read_to_end(&mut output);
        let _ = tokio::join!(send, receive);
    };
    let in_time = tokio::time::timeout(TIME_LIMIT, exchange).await.is_ok();
    unit.stop();
    let _ = tokio::time::timeout(Duration::from_secs(2), unit.finished()).await;
    Ok((output, in_time))
}

/// The whole frames of a child's output: a page number and its bytes.
fn frames(mut output: &[u8]) -> Vec<(usize, &[u8])> {
    let mut whole = Vec::new();
    while let Some((number, rest)) = output.split_first_chunk::<4>() {
        let Some((length, rest)) = rest.split_first_chunk::<4>() else {
            break;
        };
        let length = u32::from_le_bytes(*length) as usize;
        let Some((body, rest)) = rest.split_at_checked(length) else {
            break;
        };
        whole.push((u32::from_le_bytes(*number) as usize, body));
        output = rest;
    }
    whole
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absurd_page_sizes_are_refused_before_drawing() {
        for side in [0.0, -1.0, 15_000.0, 1e30, f32::NAN, f32::INFINITY] {
            assert_eq!(scale_for(side, 100.0, LONG_SIDE), None, "{side}");
            assert_eq!(scale_for(100.0, side, LONG_SIDE), None, "{side}");
        }
        assert_eq!(
            scale_for(14_400.0, 72.0, LONG_SIDE),
            Some(1568.0 / 14_400.0)
        );
        assert_eq!(scale_for(10.0, 10.0, LONG_SIDE), Some(MAX_SCALE));
    }

    #[test]
    fn a_cut_frame_is_dropped() {
        let frame = |page: u32, body: &[u8]| {
            let mut out = page.to_le_bytes().to_vec();
            out.extend((body.len() as u32).to_le_bytes());
            out.extend(body);
            out
        };
        let mut output = frame(2, b"two");
        output.extend(frame(9, b"nine"));
        output.extend(&frame(3, b"three")[..10]);
        assert_eq!(
            frames(&output),
            vec![(2, b"two".as_slice()), (9, b"nine".as_slice())]
        );
    }
}
