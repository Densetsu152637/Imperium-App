//! Reading and drawing PDF files. Pages that have no text layer and no JPEG image are drawn,
//! so a vision model can see them.
//!
//! The file is untrusted and neither the parser nor the renderer can be interrupted or given a
//! memory budget: they decode streams whole, and nested forms can make a small file take for
//! ever. So a file is read and its pages are in a child process, this program started again, held to [`MEMORY_BYTES`] by a cap unit
//! and stopped after [`TIME_LIMIT`]. Pages finished by then are kept. A crash, a stack overflow
//! or an abort on a huge allocation ends the child only.

use std::io::{Read, Write};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;

use imperium_limits::{Caps, Class, Config, Launcher, Limits, UnitSpec};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The hidden first argument that makes a program draw pages instead of running.
pub const DRAW_ARGUMENT: &str = "__draw-pdf-pages";
/// The hidden first argument that makes a program read a PDF instead of running.
pub const READ_ARGUMENT: &str = "__read-pdf";
/// The most a reading process may answer with.
const READ_BYTES: u64 = 128 * 1024 * 1024;
/// Wall time for all the pages of one file.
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
    let first = arguments.next();
    if first.as_deref().is_some_and(|first| first == READ_ARGUMENT) {
        let images = arguments.next().and_then(|n| n.to_str()?.parse().ok());
        return Some(read_from_stdin(images));
    }
    if first.is_some_and(|first| first == DRAW_ARGUMENT) {
        let pages: Vec<usize> = arguments
            .filter_map(|page| page.to_str()?.parse().ok())
            .collect();
        return Some(draw_from_stdin(&pages));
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

/// The reading child: the PDF on stdin, what was read on stdout as JSON.
fn read_from_stdin(images: Option<usize>) -> i32 {
    let mut bytes = Vec::new();
    if std::io::stdin().lock().read_to_end(&mut bytes).is_err() {
        return 1;
    }
    let read = crate::attachments::read_here(&bytes, images);
    let mut out = std::io::stdout().lock();
    match serde_json::to_writer(&mut out, &read).map(|()| out.flush()) {
        Ok(Ok(())) => 0,
        _ => 1,
    }
}

/// Reads a PDF in a child process: its text and page count, or with `images` the page images of
/// up to that many pages. `Err(Unavailable)` when no program was set to do it.
pub(crate) fn read_pdf(
    bytes: &[u8],
    images: Option<usize>,
) -> Result<crate::attachments::PdfContent, DrawError> {
    let program = PROGRAM.get().ok_or(DrawError::Unavailable)?;
    let mut arguments = vec![READ_ARGUMENT.to_string()];
    arguments.extend(images.map(|n| n.to_string()));
    let (output, in_time) = in_child(program, &arguments, bytes, READ_BYTES)?;
    match serde_json::from_slice(&output) {
        Ok(read) => Ok(read),
        Err(_) if !in_time => Err(DrawError::TooSlow),
        Err(_) => Err(DrawError::Failed),
    }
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

/// Draws the numbered pages (from 1) of a PDF, at most `count` of them given as `pages`, and
/// returns each drawn one with its number. Blocking: run it off the async runtime.
pub fn draw_pages(bytes: &[u8], pages: &[usize]) -> Result<Vec<(usize, Vec<u8>)>, DrawError> {
    let program = PROGRAM.get().ok_or(DrawError::Unavailable)?;
    let mut arguments = vec![DRAW_ARGUMENT.to_string()];
    arguments.extend(pages.iter().map(ToString::to_string));
    let most = (pages.len() * (IMAGE_BYTES + 8)) as u64;
    let (output, in_time) = in_child(program, &arguments, bytes, most)?;
    let drawn = frames(&output, pages);
    match (drawn.is_empty(), in_time) {
        (false, _) => Ok(drawn),
        (true, false) => Err(DrawError::TooSlow),
        (true, true) => Err(DrawError::Failed),
    }
}

/// Runs a capped child on `bytes`: what it wrote, at most `most` bytes, and whether it ended
/// in time.
fn in_child(
    program: &Path,
    arguments: &[String],
    bytes: &[u8],
    most: u64,
) -> Result<(Vec<u8>, bool), DrawError> {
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

async fn run_child(
    program: &Path,
    arguments: &[String],
    bytes: &[u8],
    most: u64,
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
        let mut limited = stdout.take(most);
        let receive = limited.read_to_end(&mut output);
        let _ = tokio::join!(send, receive);
    };
    let in_time = tokio::time::timeout(TIME_LIMIT, exchange).await.is_ok();
    unit.stop();
    let _ = tokio::time::timeout(Duration::from_secs(2), unit.finished()).await;
    Ok((output, in_time))
}

/// The whole frames of the child's output that name a page it was asked for.
fn frames(mut output: &[u8], pages: &[usize]) -> Vec<(usize, Vec<u8>)> {
    let mut drawn = Vec::new();
    while let Some((number, rest)) = output.split_first_chunk::<4>() {
        let Some((length, rest)) = rest.split_first_chunk::<4>() else {
            break;
        };
        let number = u32::from_le_bytes(*number) as usize;
        let length = u32::from_le_bytes(*length) as usize;
        let Some((png, rest)) = rest.split_at_checked(length) else {
            break;
        };
        if length <= IMAGE_BYTES && pages.contains(&number) {
            drawn.push((number, png.to_vec()));
        }
        output = rest;
    }
    drawn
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
    fn a_cut_or_unasked_frame_is_dropped() {
        let frame = |page: u32, body: &[u8]| {
            let mut out = page.to_le_bytes().to_vec();
            out.extend((body.len() as u32).to_le_bytes());
            out.extend(body);
            out
        };
        let mut output = frame(2, b"two");
        output.extend(frame(9, b"nine"));
        output.extend(&frame(3, b"three")[..10]);
        assert_eq!(frames(&output, &[2, 3]), vec![(2, b"two".to_vec())]);
    }
}
