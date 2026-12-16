//! Whether a header and footer's lines stay on the page.

use pdfcraft_fonts::shaped_text::thai_width;

use super::marks::{Context, HeaderFooter, bates_start, expand};
use super::place::{check, page_list};
use super::{Document, EditError};

/// A header or footer line that [`crate::add_header_footer`] would draw partly off the page.
#[derive(Debug, Clone, PartialEq)]
pub struct TooWide {
    /// The page (0-based).
    pub page: usize,
    pub line: String,
    /// The line's width and the room it has, in points.
    pub width: f64,
    pub room: f64,
}

/// The first line of `hf` on `pages` (0-based, numbered from `start_number` in the order given,
/// as [`crate::add_header_footer`] numbers them) that runs off its page: a left line past the
/// right edge from the left margin, a right line past the left edge from the right margin, a
/// centred one wider than the page.
pub fn header_footer_too_wide(doc: &Document, pages: &[usize], hf: &HeaderFooter, cx: &Context) -> Result<Option<TooWide>, EditError> {
    hf.check()?;
    let all = page_list(doc);
    check(pages, all.len())?;
    let [_, _, left, right] = hf.margins;
    let bates0 = hf.text.iter().find_map(|t| bates_start(t)).unwrap_or(1);
    let face = |s: &str, size: f64| hf.font.width(s, size, false, false);
    for (k, &i) in pages.iter().enumerate() {
        let Some(page) = all.get(i) else { continue };
        let w = page.display_size(doc).0;
        let number = u32::try_from(u64::from(hf.start_number).saturating_add(k as u64)).unwrap_or(u32::MAX);
        let bates = bates0.saturating_add(k as u64);
        for (slot, template) in hf.text.iter().enumerate().filter(|(_, t)| !t.trim().is_empty()) {
            let room = w - [left, 0.0, right].get(slot % 3).copied().unwrap_or(0.0);
            for line in expand(template, number, all.len(), bates, cx).lines().filter(|l| !l.trim().is_empty()) {
                let width = thai_width(line, hf.font_size, face);
                if width > room {
                    return Ok(Some(TooWide { page: i, line: line.to_owned(), width, room }));
                }
            }
        }
    }
    Ok(None)
}
