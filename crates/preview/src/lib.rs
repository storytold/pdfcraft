//! pdfcraft-preview — first-page preview of PDF files in the Windows File Explorer preview pane.
//!
//! [`render::render_page_fit`] draws the first page into a bounded rectangle. On Windows the crate
//! is also a cdylib, `pdfcraft_preview.dll`: the `IPreviewHandler` registered for
//! `PdfCraft.Document` files ([`windows`] module, see the README for its registration).
//!
//! The preview DLL does not link `pdfcraft_thumbnails` (that crate's COM entry points would
//! duplicate this DLL's exports).

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod render;

pub use render::{MAX_PREVIEW_SIDE, MAX_RENDER_TIME, PreviewBitmap, render_page_fit, render_page_until};

#[cfg(windows)]
#[allow(unsafe_code)]
pub mod windows;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    /// A small file whose one page decodes to `megabytes` of line drawing.
    pub(crate) fn content_bomb(megabytes: usize) -> Vec<u8> {
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        let chunk = b"10 10 m 600 780 l S\n".repeat(50_000);
        for _ in 0..megabytes {
            z.write_all(&chunk).unwrap();
        }
        let content = z.finish().unwrap();
        let mut out = b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>\nendobj\n".to_vec();
        out.extend_from_slice(format!("4 0 obj\n<< /Length {} /Filter /FlateDecode >>\nstream\n", content.len()).as_bytes());
        out.extend_from_slice(&content);
        out.extend_from_slice(b"\nendstream\nendobj\ntrailer\n<< /Size 5 /Root 1 0 R >>\n%%EOF\n");
        out
    }

    /// The file-size limit doesn't bound what a page decodes to; the time limit does, and a page
    /// cut short is an error, not a partly drawn preview.
    #[test]
    fn a_page_that_takes_too_long_is_given_up() {
        let cancelled = Arc::new(AtomicBool::new(false));
        assert!(render_page_until(content_bomb(100), 320, 240, &cancelled, Duration::from_millis(100)).is_err());
        assert!(cancelled.load(Ordering::Acquire), "it was the time limit that stopped it");
    }

    /// Such a page is also given up for the memory it takes, before its time is up.
    /// Small enough to pass the renderer's own limit, so it is the preview's that stops it.
    #[test]
    fn a_page_with_too_much_content_is_given_up() {
        let cancelled = Arc::new(AtomicBool::new(false));
        assert!(render_page_until(content_bomb(2), 800, 1000, &cancelled, Duration::from_secs(300)).is_err());
        assert!(!cancelled.load(Ordering::Acquire), "it was not the time limit that stopped it");
    }

    fn pdf(w: u32, h: u32, content: &str) -> Vec<u8> {
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] /Contents 4 0 R >>"),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len() + 1),
        ];
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for o in offsets {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
        out
    }

    #[test]
    fn the_first_page_is_fitted_into_the_pane() {
        let t = render_page_fit(pdf(200, 100, "1 0 0 rg 0 0 100 100 re f"), 320, 240).unwrap();
        assert_eq!((t.width, t.height), (320, 160));
    }
}
