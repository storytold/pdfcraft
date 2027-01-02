//! Bookmarks from text styles (#1693): a document's headings are often set apart only by how
//! they look (chapter titles in one font at one size, sections in another), not tagged as
//! headings, so New Bookmarks from Structure finds nothing. [`styles`] lists the styles the
//! text is set in; [`headings`] finds the lines in the styles chosen for each bookmark level.
//!
//! A style is a font (without its subset tag: `ABCDEF+Garamond` and `GHIJKL+Garamond` are
//! subsets of one font), the size the text is shown at, and whether it is bold and italic.
//! Lines are taken in reading order down each page: top to bottom, then left to right.

use pdfcraft_cos::Document;
use pdfcraft_organize::OutlineEntry;

/// How a line of text looks.
#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    /// The font's name, without a subset tag.
    pub font: String,
    /// The size the text is shown at, in points (rounded to a tenth).
    pub size: f64,
    pub bold: bool,
    pub italic: bool,
}

impl TextStyle {
    /// Whether `other` is this style. Sizes within a quarter point match, as the same heading
    /// size is often written with rounding differences (12 and 11.96).
    pub(crate) fn matches(&self, other: &TextStyle) -> bool {
        self.font == other.font && self.bold == other.bold && self.italic == other.italic && (self.size - other.size).abs() <= SIZE_TOLERANCE
    }
}

/// How far apart two sizes may be and still be one style.
pub(crate) const SIZE_TOLERANCE: f64 = 0.25;

/// A style and how much text is set in it.
#[derive(Clone, Debug, PartialEq)]
pub struct TextStyleUse {
    pub style: TextStyle,
    /// Lines in this style.
    pub lines: usize,
    /// Pages they are on.
    pub pages: usize,
    /// The first line in it, cut to [`SAMPLE_CHARS`] characters.
    pub sample: String,
}

/// The most pages read: a longer document is listed and searched by its first pages.
pub const MAX_PAGES: usize = 5000;
/// The most bookmarks made at once.
pub const MAX_BOOKMARKS: usize = 10_000;
/// The longest bookmark title kept, in characters (a heading run on into a paragraph).
pub(crate) const MAX_TITLE_CHARS: usize = 300;
/// The longest sample shown for a style.
const SAMPLE_CHARS: usize = 60;
/// The most styles listed, the largest first.
const MAX_STYLES: usize = 200;

/// One line of text in reading order.
#[derive(Clone)]
pub(crate) struct Line {
    pub(crate) page: usize,
    pub(crate) text: String,
    /// Whether the source line started or ended with an explicit ideographic space (U+3000)
    /// before whitespace normalization stripped it.
    pub(crate) leading_ideographic_space: bool,
    pub(crate) trailing_ideographic_space: bool,
    pub(crate) style: TextStyle,
    /// Top, bottom, left and right of its box as displayed (after the page's `/Rotate`, y up), so
    /// reading order and the join of a heading's lines are right on a turned page. Only
    /// differences between these values are used: they are offset from points on the page.
    pub(crate) top: f64,
    pub(crate) bottom: f64,
    pub(crate) left: f64,
    pub(crate) right: f64,
    /// The `/XYZ` position `[left, top]` (user space) that puts the top of the line as displayed
    /// at the top of the window. The box edge displayed on top depends on the rotation: the top
    /// edge, the left edge (90), the bottom edge (180) or the right edge (270). On a page turned
    /// a quarter it is a user-space x, so it is `left`, and `top` stays unspecified.
    pub(crate) anchor: [Option<f64>; 2],
}

impl Line {
    /// Whether this line goes on with a heading whose last line is `above`: on the same page, on
    /// the next row down, close below it and under it. A line on the same row (two headings side
    /// by side), or in another column, starts a heading of its own.
    pub(crate) fn continues(&self, above: &Line) -> bool {
        let size = self.style.size;
        let under = self.left < above.right && above.left < self.right;
        self.page == above.page && self.top < above.top - size * 0.5 && above.bottom - self.top < size * 0.6 && under
    }
}

/// A box in user space `[x0, y0, x1, y1]` on a page turned `rotation` degrees clockwise → its
/// displayed top, bottom, left and right (y up), and the `/XYZ` anchor of its displayed top.
fn displayed(rotation: i64, [x0, y0, x1, y1]: [f64; 4]) -> ([f64; 4], [Option<f64>; 2]) {
    let (xl, xh, yl, yh) = (x0.min(x1), x0.max(x1), y0.min(y1), y0.max(y1));
    match rotation {
        90 => ([-xl, -xh, yl, yh], [Some(xl), None]),
        180 => ([-yl, -yh, -xh, -xl], [None, Some(yl)]),
        270 => ([xh, xl, -yh, -yl], [Some(xh), None]),
        _ => ([yh, yl, xl, xh], [None, Some(yh)]),
    }
}

/// `name` without a subset tag: six capital letters and a `+` (ISO 32000-2 §9.9.2).
fn without_subset_tag(name: &str) -> &str {
    match name.split_once('+') {
        Some((tag, rest)) if tag.len() == 6 && tag.bytes().all(|b| b.is_ascii_uppercase()) && !rest.is_empty() => rest,
        _ => name,
    }
}

/// The text lines of `doc`'s first [`MAX_PAGES`] pages, each page's in reading order. Text that
/// is only whitespace, or whose size can't be read, is left out.
pub(crate) fn lines(doc: &Document) -> Vec<Line> {
    read_lines(doc).0
}

/// [`lines`], and how many pages' text was read: a page whose text can't be read (its content
/// past the page's decode allowance, say) is skipped and not counted.
pub(crate) fn read_lines(doc: &Document) -> (Vec<Line>, usize) {
    let pages = pdfcraft_organize::page_count(doc).unwrap_or(0).min(MAX_PAGES);
    let rotations = pdfcraft_organize::page_rotations(doc).unwrap_or_default();
    let mut out = Vec::new();
    let mut read = 0usize;
    for page in 0..pages {
        let rotation = rotations.get(page).copied().unwrap_or(0);
        let Ok(found) = pdfcraft_edit::text_lines(doc, page) else { continue };
        read = read.saturating_add(1);
        let mut on_page: Vec<Line> = found
            .into_iter()
            .filter_map(|l| {
                let edge_trimmed = l.text.trim_matches(|c: char| c.is_whitespace() && c != '\u{3000}');
                let leading_ideographic_space = edge_trimmed.starts_with('\u{3000}');
                let trailing_ideographic_space = edge_trimmed.ends_with('\u{3000}');
                let text = l.text.split_whitespace().collect::<Vec<_>>().join(" ");
                // `size` is the size the line is shown at in user space (the `Tf` size times the
                // text rendering matrix), so `1 Tf` with a 14× text matrix is 14.
                let size = l.size;
                let [x0, y0, x1, y1] = l.rect;
                let ok = !text.is_empty() && size.is_finite() && size > 0.0 && [x0, y0, x1, y1].iter().all(|v| v.is_finite());
                let ([top, bottom, left, right], anchor) = displayed(rotation, l.rect);
                ok.then(|| Line {
                    page,
                    text,
                    leading_ideographic_space,
                    trailing_ideographic_space,
                    style: TextStyle {
                        font: without_subset_tag(&l.base_font).to_string(),
                        size: (size * 10.0).round() / 10.0,
                        bold: l.bold,
                        italic: l.italic,
                    },
                    top,
                    bottom,
                    left,
                    right,
                    anchor,
                })
            })
            .collect();
        // Down the page; along each row from the left. Boxes of one row differ by a fraction
        // of a point, so rows are compared at a tenth of a point.
        on_page.sort_by(|a, b| (b.top * 10.0).round().total_cmp(&(a.top * 10.0).round()).then(a.left.total_cmp(&b.left)));
        out.extend(on_page);
    }
    (out, read)
}

/// The styles `doc`'s text is set in, the largest size first (then the most used): headings
/// are usually larger than the text around them.
pub fn styles(doc: &Document) -> Vec<TextStyleUse> {
    let mut uses: Vec<(TextStyleUse, Option<usize>)> = Vec::new();
    // The styles by font, weight, slant and size in quarter points, so a line is matched against
    // the few styles near its size rather than every style found (a page can hold thousands).
    // A size matches within a quarter point: the bucket's neighbours are looked at too.
    let mut index: std::collections::HashMap<(String, bool, bool, i64), Vec<usize>> = std::collections::HashMap::new();
    let bucket = |size: f64| (size / SIZE_TOLERANCE).floor() as i64;
    for line in lines(doc) {
        let key = |b: i64| (line.style.font.clone(), line.style.bold, line.style.italic, b);
        let b = bucket(line.style.size);
        let found = [b.saturating_sub(1), b, b.saturating_add(1)]
            .into_iter()
            .filter_map(|b| index.get(&key(b)))
            .flatten()
            .copied()
            .find(|&i| uses.get(i).is_some_and(|(u, _)| u.style.matches(&line.style)));
        match found.and_then(|i| uses.get_mut(i)) {
            Some((u, last_page)) => {
                u.lines = u.lines.saturating_add(1);
                if *last_page != Some(line.page) {
                    u.pages = u.pages.saturating_add(1);
                    *last_page = Some(line.page);
                }
            }
            None => {
                let sample = line.text.chars().take(SAMPLE_CHARS).collect();
                index.entry(key(b)).or_default().push(uses.len());
                uses.push((TextStyleUse { style: line.style, lines: 1, pages: 1, sample }, Some(line.page)));
            }
        }
    }
    let mut uses: Vec<TextStyleUse> = uses.into_iter().map(|(u, _)| u).collect();
    uses.sort_by(|a, b| b.style.size.total_cmp(&a.style.size).then(b.lines.cmp(&a.lines)));
    uses.truncate(MAX_STYLES);
    uses
}

/// Appends a wrapped line `next` onto `title`, bounded by `max_chars` characters. Inserts a word
/// space when `force_space` is set (e.g. an explicit U+3000 ideographic space sat at the wrap) or
/// when the boundary needs one (omitted between unspaced Chinese and Japanese characters),
/// provided `title` is non-empty, no whitespace already sits at the boundary, and at least one
/// character of `next` also fits. Sets `*capped` once a continuation is truncated or dropped at
/// `max_chars`, so later wrapped lines cannot skip a dropped line and fill remaining room.
pub(crate) fn append_wrapped_line(title: &mut String, capped: &mut bool, next: &str, max_chars: usize, force_space: bool) {
    if *capped || next.is_empty() {
        return;
    }
    let mut room = max_chars.saturating_sub(title.chars().count());
    if room == 0 {
        *capped = true;
        return;
    }
    let need_space = if force_space {
        !title.is_empty() && !title.ends_with(char::is_whitespace) && !next.starts_with(char::is_whitespace)
    } else {
        pdfcraft_a11y::join_needs_space(title, next)
    };
    if need_space {
        if room <= 1 {
            *capped = true;
            return;
        }
        title.push(' ');
        room -= 1;
    }
    let mut chars = next.chars();
    for c in chars.by_ref().take(room) {
        title.push(c);
    }
    if chars.next().is_some() {
        *capped = true;
    }
}

/// The bookmarks for the lines in `levels`' styles: a line in `levels[0]`'s style is a level-1
/// bookmark, `levels[1]`'s a level-2 one under the level-1 bookmark before it, and so on. A
/// heading set on several lines (one after another in the same style, close below each other)
/// is one bookmark. Each goes to the top of its heading as displayed, also on a turned page.
pub fn headings(doc: &Document, levels: &[TextStyle]) -> Vec<OutlineEntry> {
    let mut entries: Vec<OutlineEntry> = Vec::new();
    // The heading the previous line belonged to: its level, its last line, and whether its title
    // has already hit `MAX_TITLE_CHARS`.
    let mut open: Option<(usize, Line, bool)> = None;
    for line in lines(doc) {
        let Some(level) = levels.iter().position(|s| s.matches(&line.style)) else {
            open = None;
            continue;
        };
        let continuation = open
            .as_ref()
            .filter(|(l, above, _)| *l == level && line.continues(above))
            .map(|(_, above, capped)| (above.trailing_ideographic_space || line.leading_ideographic_space, *capped));
        let capped = if let Some((force_space, mut capped)) = continuation {
            if let Some(e) = entries.last_mut() {
                append_wrapped_line(&mut e.title, &mut capped, &line.text, MAX_TITLE_CHARS, force_space);
            }
            capped
        } else {
            if entries.len() >= MAX_BOOKMARKS {
                break;
            }
            // The level counts from 1; the position in `levels` is at most its length, which a
            // caller keeps small (a few levels), so it fits a u8.
            let level = u8::try_from(level.saturating_add(1)).unwrap_or(u8::MAX);
            let [left, top] = line.anchor;
            let mut chars = line.text.chars();
            let title: String = chars.by_ref().take(MAX_TITLE_CHARS).collect();
            let capped = chars.next().is_some();
            entries.push(OutlineEntry { level, title, page: line.page, element: None, left, top });
            capped
        };
        open = Some((level, line, capped));
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subset_tags_are_left_out_of_the_font_name() {
        assert_eq!(without_subset_tag("ABCDEF+Garamond-Bold"), "Garamond-Bold");
        assert_eq!(without_subset_tag("Garamond-Bold"), "Garamond-Bold");
        assert_eq!(without_subset_tag("ABCDE+Garamond"), "ABCDE+Garamond", "a tag is six letters");
        assert_eq!(without_subset_tag("abcdef+Garamond"), "abcdef+Garamond", "capital letters");
        assert_eq!(without_subset_tag("ABCDEF+"), "ABCDEF+", "nothing after the tag");
        assert_eq!(without_subset_tag("ÄBCDEF+x"), "ÄBCDEF+x");
    }

    #[test]
    fn styles_match_within_a_quarter_point() {
        let s = |size| TextStyle { font: "Garamond".into(), size, bold: true, italic: false };
        assert!(s(12.0).matches(&s(11.8)));
        assert!(!s(12.0).matches(&s(11.7)));
        assert!(!s(12.0).matches(&TextStyle { bold: false, ..s(12.0) }));
        assert!(!s(12.0).matches(&TextStyle { font: "Times".into(), ..s(12.0) }));
    }

    #[test]
    fn wrapped_cjk_headings_join_without_a_space_while_latin_and_mixed_keep_one() {
        let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap 1 begincodespacerange <00> <FF> endcodespacerange \
            11 beginbfchar <01> <7B2C> <02> <4E00> <03> <7AE0> <04> <5F15> <05> <8A00> <06> <306F> <07> <3058> <08> <3081> <09> <306B> <0A> <8A2D> <0B> <5B9A> endbfchar \
            1 beginbfrange <20> <7E> <0020> endbfrange endcmap end end";
        let near_cap = "a".repeat(MAX_TITLE_CHARS - 1);
        let page = format!(
            "BT /F1 18 Tf 72 740 Td <010203> Tj ET BT /F1 18 Tf 72 720 Td <0405> Tj ET \
             BT /F1 18 Tf 72 660 Td <06070809> Tj ET BT /F1 18 Tf 72 640 Td <0A0B> Tj ET \
             BT /F1 18 Tf 72 580 Td (Getting started) Tj ET BT /F1 18 Tf 72 560 Td (with the toolkit) Tj ET \
             BT /F1 18 Tf 72 500 Td (Chapter 1) Tj ET BT /F1 18 Tf 72 480 Td <0405> Tj ET \
             BT /F1 18 Tf 72 420 Td <013103> Tj ET BT /F1 18 Tf 72 400 Td (Overview) Tj ET \
             BT /F1 18 Tf 72 340 Td ({near_cap}) Tj ET BT /F1 18 Tf 72 320 Td (word) Tj ET"
        );
        let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding \
            /FirstChar 1 /LastChar 11 /Widths [1000 1000 1000 1000 1000 1000 1000 1000 1000 1000 1000] \
            /FontDescriptor << /MissingWidth 500 >> /ToUnicode 6 0 R >>";
        let bytes = pdfcraft_testkit::Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 4000 792] /Resources << /Font << /F1 5 0 R >> >> >>")
            .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>")
            .stream("", &page)
            .obj(font)
            .stream("", cmap)
            .build();
        let doc = Document::open(std::sync::Arc::new(bytes)).unwrap();
        let style = styles(&doc)[0].style.clone();
        let found = headings(&doc, &[style]);
        let titles: Vec<&str> = found.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(titles, ["第一章引言", "はじめに設定", "Getting started with the toolkit", "Chapter 1 引言", "第1章 Overview", near_cap.as_str()]);
    }

    #[test]
    fn wrapped_cjk_headings_keep_explicit_ideographic_space_but_drop_ordinary_space() {
        let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap 1 begincodespacerange <00> <FF> endcodespacerange \
            6 beginbfchar <01> <7B2C> <02> <4E00> <03> <7AE0> <04> <5F15> <05> <8A00> <06> <3000> endbfchar \
            1 beginbfrange <20> <7E> <0020> endbfrange endcmap end end";
        let page = "BT /F1 18 Tf 72 740 Td <01020306> Tj ET BT /F1 18 Tf 72 720 Td <0405> Tj ET \
             BT /F1 18 Tf 72 660 Td <010203> Tj ET BT /F1 18 Tf 72 640 Td <060405> Tj ET \
             BT /F1 18 Tf 72 580 Td <0102030620> Tj ET BT /F1 18 Tf 72 560 Td <0405> Tj ET \
             BT /F1 18 Tf 72 500 Td <01020320> Tj ET BT /F1 18 Tf 72 480 Td <0405> Tj ET \
             BT /F1 18 Tf 72 420 Td <010203> Tj ET BT /F1 18 Tf 72 400 Td <0405> Tj ET";
        let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding \
            /FirstChar 1 /LastChar 6 /Widths [1000 1000 1000 1000 1000 1000] \
            /FontDescriptor << /MissingWidth 500 >> /ToUnicode 6 0 R >>";
        let bytes = pdfcraft_testkit::Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> >>")
            .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>")
            .stream("", page)
            .obj(font)
            .stream("", cmap)
            .build();
        let doc = Document::open(std::sync::Arc::new(bytes)).unwrap();
        let style = styles(&doc)[0].style.clone();
        let found = headings(&doc, &[style]);
        let titles: Vec<&str> = found.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(titles, ["第一章 引言", "第一章 引言", "第一章 引言", "第一章引言", "第一章引言"]);
    }

    #[test]
    fn capped_wrapped_heading_does_not_skip_a_line_and_append_later_text() {
        let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap 1 begincodespacerange <00> <FF> endcodespacerange \
            6 beginbfchar <01> <7AE0> <02> <5F15> <03> <8A00> <04> <8A2D> <05> <5B9A> <06> <3000> endbfchar \
            endcmap end end";
        // Line 1: 299 × 章 + U+3000 (room == 1 after trimming trailing whitespace).
        // Line 2: 引言 (needs a forced space, so room <= 1 drops it).
        // Line 3: 設定 (no forced space, must NOT skip line 2 and append 設).
        let line1 = format!("<{}06>", "01".repeat(MAX_TITLE_CHARS - 1));
        let page = format!(
            "BT /F1 18 Tf 72 740 Td {line1} Tj ET \
             BT /F1 18 Tf 72 720 Td <0203> Tj ET \
             BT /F1 18 Tf 72 700 Td <0405> Tj ET"
        );
        let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding \
            /FirstChar 1 /LastChar 6 /Widths [1000 1000 1000 1000 1000 1000] \
            /FontDescriptor << /MissingWidth 500 >> /ToUnicode 6 0 R >>";
        let bytes = pdfcraft_testkit::Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 6000 792] /Resources << /Font << /F1 5 0 R >> >> >>")
            .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>")
            .stream("", &page)
            .obj(font)
            .stream("", cmap)
            .build();
        let doc = Document::open(std::sync::Arc::new(bytes)).unwrap();
        let style = styles(&doc)[0].style.clone();
        let expected = "章".repeat(MAX_TITLE_CHARS - 1);
        let found = headings(&doc, &[style]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].title, expected);

        let mut title = expected.clone();
        let mut capped = false;
        append_wrapped_line(&mut title, &mut capped, "引言", MAX_TITLE_CHARS, true);
        assert!(capped);
        append_wrapped_line(&mut title, &mut capped, "設定", MAX_TITLE_CHARS, false);
        assert_eq!(title, expected);
    }
}
