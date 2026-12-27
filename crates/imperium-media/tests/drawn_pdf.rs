//! Drawing PDF pages: the attachment reaches a model as page images, within the limits.

use std::path::Path;
use std::time::Instant;

use imperium_media::attachments::{PDF_IMAGES, page_images, pdf_text, render, undescribed};
use imperium_media::pdf_draw::{self, DrawError, IMAGE_BYTES, LONG_SIDE, TIME_LIMIT};
use imperium_protocol::session::{Attachment, AttachmentKind};

/// A red square: a page that is only drawn.
const SQUARE: &str = "1 0 0 rg 20 20 60 60 re f";
/// A stand-in for a JPEG: it is passed on as it is, never decoded.
const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3, 0xFF, 0xD9];

fn helper() {
    pdf_draw::set_draw_program(Path::new(env!("CARGO_BIN_EXE_pdf_draw_probe")));
}

/// A PDF of these numbered objects, the first of them the catalog.
fn pdf(objects: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n", index + 1).bytes());
        out.extend(object);
        out.extend(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
    for offset in offsets {
        out.extend(format!("{offset:010} 00000 n \n").bytes());
    }
    out.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .bytes(),
    );
    out
}

fn stream(dictionary: &str, data: &[u8]) -> Vec<u8> {
    let mut out = format!("<< {dictionary} /Length {} >>\nstream\n", data.len()).into_bytes();
    out.extend(data);
    out.extend(b"\nendstream");
    out
}

enum Page {
    Drawn(&'static str),
    Text,
    Jpeg,
}

/// A document of these pages, each `size` points (a `MediaBox` upper corner).
fn document(pages: &[Page], size: &str) -> Vec<u8> {
    // Objects 1 to 4: catalog, page tree, font, image. Then a page and its content each.
    let kids: String = (0..pages.len())
        .map(|i| format!("{} 0 R ", 5 + i * 2))
        .collect();
    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", pages.len()).into_bytes(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        stream(
            "/Type /XObject /Subtype /Image /Width 8 /Height 8 /ColorSpace /DeviceRGB \
             /BitsPerComponent 8 /Filter /DCTDecode",
            JPEG,
        ),
    ];
    for (i, page) in pages.iter().enumerate() {
        let (resources, content) = match page {
            Page::Drawn(content) => ("", *content),
            Page::Text => (
                "/Font << /F1 3 0 R >>",
                "BT /F1 12 Tf 10 50 Td (Some words) Tj ET",
            ),
            Page::Jpeg => (
                "/XObject << /Im0 4 0 R >>",
                "q 100 0 0 100 0 0 cm /Im0 Do Q",
            ),
        };
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {size}] /Resources << {resources} >> \
                 /Contents {} 0 R >>",
                6 + i * 2
            )
            .into_bytes(),
        );
        objects.push(stream("", content.as_bytes()));
    }
    pdf(&objects)
}

/// The width and height of a PNG `data:` URL, and its size in bytes.
fn png(url: &str) -> (u32, u32, usize) {
    use base64::Engine;
    let data = url.strip_prefix("data:image/png;base64,").expect("a PNG");
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .expect("base64");
    let side = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().expect("IHDR"));
    (side(16), side(20), bytes.len())
}

fn attached(dir: &Path, bytes: &[u8], vision: bool) -> Attachment {
    let path = dir.join("file.pdf");
    std::fs::write(&path, bytes).expect("fixture");
    let path = path
        .canonicalize()
        .expect("canonical")
        .display()
        .to_string();
    Attachment {
        id: "a1".into(),
        name: "file.pdf".into(),
        kind: AttachmentKind::Pdf,
        mime: "application/pdf".into(),
        path: path.strip_prefix(r"\\?\").unwrap_or(&path).into(),
        size: bytes.len() as u64,
        copied: false,
        vision,
        preview: None,
    }
}

#[test]
fn a_drawn_only_page_reaches_a_model_with_and_without_vision() {
    helper();
    let dir = tempfile::tempdir().expect("tempdir");
    let bytes = document(&[Page::Drawn(SQUARE)], "200 100");

    let rendered = render(&[attached(dir.path(), &bytes, true)]);
    assert_eq!(rendered.images.len(), 1, "{}", rendered.text);
    let (width, height, size) = png(&rendered.images[0]);
    // Small pages are enlarged at most three times.
    assert_eq!((width, height), (600, 300));
    assert!(size <= IMAGE_BYTES);
    assert!(rendered.text.contains("1 page image from this PDF"));

    let (found, failed) = undescribed(&[attached(dir.path(), &bytes, false)]);
    assert!(failed.is_empty(), "{failed:?}");
    assert_eq!(found[0].what, "scanned PDF pages");
    assert_eq!(found[0].images, rendered.images);
}

#[test]
fn pages_keep_their_order_and_the_limit_with_jpegs_and_text() {
    helper();
    let bytes = document(&[Page::Drawn(SQUARE), Page::Text, Page::Jpeg], "100 100");
    let (images, failure) = page_images(&bytes, PDF_IMAGES);
    assert!(failure.is_none(), "{failure:?}");
    assert_eq!(images.len(), 2, "the text page is not drawn");
    assert!(images[0].starts_with("data:image/png;"));
    assert!(images[1].starts_with("data:image/jpeg;"));

    let many: Vec<Page> = (0..PDF_IMAGES + 3)
        .map(|i| {
            if i % 2 == 0 {
                Page::Jpeg
            } else {
                Page::Drawn(SQUARE)
            }
        })
        .collect();
    let (images, _) = page_images(&document(&many, "100 100"), PDF_IMAGES);
    assert_eq!(images.len(), PDF_IMAGES);
    for (i, image) in images.iter().enumerate() {
        let kind = if i % 2 == 0 { "jpeg" } else { "png" };
        assert!(image.starts_with(&format!("data:image/{kind};")), "{i}");
    }
}

#[test]
fn text_and_blank_pages_are_not_drawn() {
    helper();
    let bytes = document(&[Page::Text, Page::Drawn("")], "100 100");
    let (images, _) = page_images(&bytes, PDF_IMAGES);
    assert!(images.is_empty(), "{}", images.len());
}

#[test]
fn pages_are_bounded_in_pixels_and_absurd_sizes_are_skipped() {
    helper();
    let bytes = document(&[Page::Drawn(SQUARE)], "14000 7000");
    let drawn = pdf_draw::draw_pages(&bytes, &[1]).expect("drawn");
    assert_eq!(drawn.len(), 1);
    let side = u32::from_be_bytes(drawn[0].1[16..20].try_into().expect("IHDR"));
    assert_eq!(side, u32::from(LONG_SIDE));

    let absurd = document(&[Page::Drawn(SQUARE)], "1000000000 1000000000");
    assert!(matches!(
        pdf_draw::draw_pages(&absurd, &[1]),
        Err(DrawError::Failed)
    ));
}

#[test]
fn a_broken_file_is_an_error_and_keeps_the_text_block() {
    helper();
    let broken = b"%PDF-1.4\nnot really".to_vec();
    assert!(matches!(
        pdf_draw::draw_pages(&broken, &[1]),
        Err(DrawError::Failed)
    ));
    let dir = tempfile::tempdir().expect("tempdir");
    let rendered = render(&[attached(dir.path(), &broken, true)]);
    assert!(rendered.images.is_empty());
    assert!(
        rendered.text.contains("could not be extracted"),
        "{}",
        rendered.text
    );
}

#[test]
fn a_page_that_would_take_for_ever_is_stopped() {
    helper();
    // Eight forms, each drawing the next twenty times: 20^8 squares from a few kilobytes.
    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 500 500] \
          /Resources << /XObject << /F 5 0 R >> >> /Contents 4 0 R >>"
            .to_vec(),
        stream("", b"/F Do"),
    ];
    let depth = 8;
    for level in 0..depth {
        let (resources, content) = if level + 1 == depth {
            (String::new(), "0 0 500 500 re f ".repeat(20))
        } else {
            (
                format!("/XObject << /F {} 0 R >>", 6 + level),
                "/F Do ".repeat(20),
            )
        };
        objects.push(stream(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [0 0 500 500] /Resources << {resources} >>"
            ),
            content.as_bytes(),
        ));
    }
    let bytes = pdf(&objects);
    let started = Instant::now();
    let drawn = pdf_draw::draw_pages(&bytes, &[1]);
    assert!(matches!(drawn, Err(DrawError::TooSlow)), "{drawn:?}");
    assert!(started.elapsed() < TIME_LIMIT * 2);
}

#[test]
fn a_page_that_would_use_too_much_memory_ends_the_child_only() {
    helper();
    // An image declaring ten billion pixels.
    let objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] \
          /Resources << /XObject << /Im 5 0 R >> >> /Contents 4 0 R >>"
            .to_vec(),
        stream("", b"q 100 0 0 100 0 0 cm /Im Do Q"),
        stream(
            "/Type /XObject /Subtype /Image /Width 100000 /Height 100000 \
             /ColorSpace /DeviceRGB /BitsPerComponent 8",
            &[0; 64],
        ),
    ];
    let started = Instant::now();
    // Whatever the renderer makes of it, this returns and the test process lives.
    let _ = pdf_draw::draw_pages(&pdf(&objects), &[1]);
    assert!(started.elapsed() < TIME_LIMIT * 2);
}

#[test]
fn a_hostile_file_ends_reading_its_text_without_text() {
    helper();
    // The forms of the page that would take for ever, read for its text.
    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 500 500] \
          /Resources << /XObject << /F 5 0 R >> >> /Contents 4 0 R >>"
            .to_vec(),
        stream("", b"/F Do"),
    ];
    for level in 0..8 {
        let (resources, content) = if level == 7 {
            (String::new(), "f ".repeat(20))
        } else {
            (
                format!("/XObject << /F {} 0 R >>", 6 + level),
                "/F Do ".repeat(20),
            )
        };
        objects.push(stream(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [0 0 500 500] /Resources << {resources} >>"
            ),
            content.as_bytes(),
        ));
    }
    let started = Instant::now();
    let (text, _) = pdf_text(&pdf(&objects));
    assert!(text.is_none_or(|text| text.trim().is_empty()));
    assert!(started.elapsed() < TIME_LIMIT * 2);
}

#[test]
fn a_form_that_draws_itself_ends_only_the_reading_child() {
    helper();
    let bytes = pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R \
           /Resources << /XObject << /F 5 0 R >> >> >>"
            .to_vec(),
        stream("", b"/F Do"),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 100 100] \
             /Resources << /XObject << /F 5 0 R >> >>",
            b"/F Do",
        ),
    ]);
    let started = Instant::now();
    let (text, _) = pdf_text(&bytes);
    assert!(text.is_none_or(|text| text.trim().is_empty()));
    assert!(started.elapsed() < TIME_LIMIT * 3);
}

#[test]
fn the_text_of_earlier_pages_is_kept_when_a_later_one_never_ends() {
    helper();
    let bytes = pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 6 0 R] /Count 2 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R \
           /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_vec(),
        stream("", b"BT /F1 12 Tf 10 50 Td (Some words) Tj ET"),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 7 0 R \
           /Resources << /XObject << /F 8 0 R >> >> >>"
            .to_vec(),
        stream("", b"/F Do"),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 100 100] \
             /Resources << /XObject << /F 8 0 R >> >>",
            b"/F Do",
        ),
    ]);
    let (text, pages) = pdf_text(&bytes);
    assert_eq!(pages, Some(2));
    let text = text.expect("the first page's text");
    assert!(text.contains("Some words"), "{text}");
    assert!(text.contains("The text stops here"), "{text}");
}
