// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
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

/// A header or footer line that [`crate::add_header_footer`] would draw above or below its page.
#[derive(Debug, Clone, PartialEq)]
pub struct OffPage {
    /// The page (0-based).
    pub page: usize,
    pub line: String,
    /// The page's height, in points.
    pub height: f64,
}

/// Slack for the float rounding of a line set on a zero margin, in points.
const ROUNDING: f64 = 1e-6;

/// One drawn line of a header or footer on one page, as [`crate::add_header_footer`] lays it out.
struct Placed<'a> {
    page: usize,
    size: (f64, f64),
    slot: usize,
    /// The line's index among its template's lines, and how many lines the template has.
    index: usize,
    lines: usize,
    line: &'a str,
}

/// Calls `visit` on every line of `hf` with text on `pages` (0-based, numbered from
/// `start_number` in the order given, as [`crate::add_header_footer`] numbers them) until it
/// returns `Some`.
fn first_line<T>(
    doc: &Document,
    pages: &[usize],
    hf: &HeaderFooter,
    cx: &Context,
    mut visit: impl FnMut(&Placed) -> Option<T>,
) -> Result<Option<T>, EditError> {
    hf.check()?;
    let all = page_list(doc);
    check(pages, all.len())?;
    let bates0 = hf.text.iter().find_map(|t| bates_start(t)).unwrap_or(1);
    for (k, &i) in pages.iter().enumerate() {
        let Some(page) = all.get(i) else { continue };
        let size = page.display_size(doc);
        let number = u32::try_from(u64::from(hf.start_number).saturating_add(k as u64)).unwrap_or(u32::MAX);
        let bates = bates0.saturating_add(k as u64);
        for (slot, template) in hf.text.iter().enumerate().filter(|(_, t)| !t.trim().is_empty()) {
            let text = expand(template, number, all.len(), bates, cx);
            let lines = text.lines().count();
            for (index, line) in text.lines().enumerate().filter(|(_, l)| !l.trim().is_empty()) {
                if let Some(found) = visit(&Placed { page: i, size, slot, index, lines, line }) {
                    return Ok(Some(found));
                }
            }
        }
    }
    Ok(None)
}

/// The first line of `hf` on `pages` (0-based, numbered from `start_number` in the order given,
/// as [`crate::add_header_footer`] numbers them) that runs off its page: a left line past the
/// right edge from the left margin, a right line past the left edge from the right margin, a
/// centred one wider than the page.
pub fn header_footer_too_wide(doc: &Document, pages: &[usize], hf: &HeaderFooter, cx: &Context) -> Result<Option<TooWide>, EditError> {
    let [_, _, left, right] = hf.margins;
    let face = |s: &str, size: f64| hf.font.width(s, size, false, false);
    first_line(doc, pages, hf, cx, |p| {
        let room = p.size.0 - [left, 0.0, right].get(p.slot % 3).copied().unwrap_or(0.0);
        let width = thai_width(p.line, hf.font_size, face);
        (width > room).then(|| TooWide { page: p.page, line: p.line.to_owned(), width, room })
    })
}

/// The first line of `hf` on `pages` (numbered as [`header_footer_too_wide`] numbers them) that
/// [`crate::add_header_footer`] would put above or below its page: one whose baseline is below the
/// bottom edge, or whose text, 0.8 of the font size tall as headers hang, reaches past the top.
/// Headers stack down from the top margin and footers up from the bottom one, so a short page,
/// large margins or many lines push lines off. Descenders are not counted: a footer on a zero
/// bottom margin sits on the edge and passes.
pub fn header_footer_off_page(doc: &Document, pages: &[usize], hf: &HeaderFooter, cx: &Context) -> Result<Option<OffPage>, EditError> {
    let [top, bottom, _, _] = hf.margins;
    let size = hf.font_size;
    let line_h = size * 1.2;
    first_line(doc, pages, hf, cx, |p| {
        let height = p.size.1;
        let baseline = if p.slot < 3 {
            height - top - size * 0.8 - p.index as f64 * line_h
        } else {
            bottom + p.lines.saturating_sub(1).saturating_sub(p.index) as f64 * line_h
        };
        (baseline < -ROUNDING || baseline + size * 0.8 > height + ROUNDING).then(|| OffPage { page: p.page, line: p.line.to_owned(), height })
    })
}
