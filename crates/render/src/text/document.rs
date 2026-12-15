//! Document-level evidence: page furniture, the running heads, folios, page numbers and notices that repeat from page
//! to page in the outer bands. A selection that carries on from one page to the next reads the text that continues
//! across the page break, not the furniture of the pages it passes.

use std::ops::Range;

use super::{PageText, layout::union};

/// Lines whose middle is nearer the top or bottom edge of the page than this share of its height are in its outer band.
const BAND: f32 = 0.1;
/// Pages either side a page's furniture is looked for on: facing pages alternate theirs, so the page two away repeats it.
pub const FURNITURE_REACH: usize = 2;

struct BandLine {
    glyphs: Range<usize>,
    key: String,
    folio: Option<usize>,
    bounds: [f32; 4],
}

/// The horizontal lines of `text` in the outer bands of a page `size` points large (width, height).
fn band_lines(text: &PageText, size: [f32; 2]) -> Vec<BandLine> {
    let mut lines = Vec::new();
    let mut start = 0;
    while start < text.glyphs.len() {
        let line = text.line_of[start];
        let end = start + text.line_of[start..].iter().take_while(|&&l| l == line).count();
        let glyphs = &text.glyphs[start..end];
        let horizontal = glyphs.iter().all(|g| g.direction[0] > 0.99);
        let inked = glyphs.iter().filter(|g| !g.text.trim().is_empty());
        let bounds = inked.map(|g| g.rect).reduce(|mut b, r| {
            union(&mut b, &r);
            b
        });
        if let Some(bounds) = bounds.filter(|_| horizontal) {
            let middle = (bounds[1] + bounds[3]) * 0.5;
            if middle <= BAND * size[1] || middle >= (1.0 - BAND) * size[1] {
                let (key, folio) = key(&text.text_of(start..end), middle >= (1.0 - BAND) * size[1]);
                lines.push(BandLine { glyphs: start..end, key, folio, bounds });
            }
        }
        start = end;
    }
    lines
}

/// Only a folio varies between matching lines. Keep other numbers literal so
/// numbered headings and list items in the outer band survive cross-page copy.
fn key(text: &str, footer: bool) -> (String, Option<usize>) {
    let mut folio = None;
    let mut words: Vec<_> = text.split_whitespace().collect();
    let number = |w: &str| !w.is_empty() && w.chars().all(char::is_numeric);
    let masthead = |words: &[&str]| {
        footer && words.iter().flat_map(|w| w.chars()).any(char::is_uppercase) && !words.iter().flat_map(|w| w.chars()).any(char::is_lowercase)
    };
    let mut page_number = |word: &mut &str, explicit: bool| {
        if (explicit || word.len() <= 3)
            && word.bytes().all(|b| b.is_ascii_digit())
            && let Ok(n) = word.parse()
        {
            folio = Some(n);
            *word = "#";
        }
    };
    match words.as_mut_slice() {
        [n] if number(n) && n.len() > 3 => return (String::new(), None),
        [n] if number(n) => page_number(n, false),
        [label, n] if label.eq_ignore_ascii_case("page") && number(n) => page_number(n, true),
        [label, n, of, total] if label.eq_ignore_ascii_case("page") && number(n) && of.eq_ignore_ascii_case("of") && number(total) => {
            page_number(n, true)
        }
        // A number in a masthead needs matching pagination on the next facing page.
        // Leave years literal and require a dated masthead for a trailing number.
        [n, rest @ ..] if number(n) && masthead(rest) => page_number(n, false),
        [rest @ .., n] if masthead(rest) && rest.iter().any(|w| w.len() == 4 && number(w)) => page_number(n, false),
        _ => {}
    }
    (words.join(" ").to_lowercase(), folio)
}

/// Whether two band lines are one piece of furniture: the same text but for figures, at the same height within a line,
/// aligned on their start, their end or their middle within two line heights.
fn repeats(a: &BandLine, b: &BandLine, page: usize, other: usize) -> bool {
    match (a.folio, b.folio) {
        (None, None) => {}
        (Some(n), Some(m)) => {
            let distance = page.abs_diff(other);
            if (distance != 2 && !(distance == 1 && (a.key == "#" || a.key.starts_with("page #"))))
                || n.abs_diff(m) != distance
                || n.cmp(&m) != page.cmp(&other)
            {
                return false;
            }
        }
        _ => return false,
    }
    let h = (a.bounds[3] - a.bounds[1]).max(b.bounds[3] - b.bounds[1]).max(0.1);
    let middle = |r: &[f32; 4]| (r[0] + r[2]) * 0.5;
    !a.key.is_empty()
        && a.key == b.key
        && ((a.bounds[1] + a.bounds[3]) - (b.bounds[1] + b.bounds[3])).abs() * 0.5 <= h
        && ((a.bounds[0] - b.bounds[0]).abs() <= 2.0 * h
            || (a.bounds[2] - b.bounds[2]).abs() <= 2.0 * h
            || (middle(&a.bounds) - middle(&b.bounds)).abs() <= 2.0 * h)
}

/// The glyph ranges of the lines of `page`, `size` points large, that are page furniture: lines of its outer bands that
/// repeat on one of `others`, the pages at most [`FURNITURE_REACH`] away read so far, each with its size.
pub fn furniture(index: usize, page: &PageText, size: [f32; 2], others: &[(usize, &PageText, [f32; 2])]) -> Vec<Range<usize>> {
    let mine = band_lines(page, size);
    if mine.is_empty() {
        return Vec::new();
    }
    let theirs: Vec<_> = others.iter().map(|(i, text, size)| (*i, band_lines(text, *size))).collect();
    mine.into_iter()
        .filter(|line| theirs.iter().any(|(i, lines)| lines.iter().any(|other| repeats(line, other, index, *i))))
        .map(|line| line.glyphs)
        .collect()
}

/// `range` without the glyphs of `furniture` (sorted line ranges), except a line holding one of `kept` (where a
/// selection starts or ends): the pieces left, in order.
pub fn without_furniture(range: Range<usize>, furniture: &[Range<usize>], kept: &[usize]) -> Vec<Range<usize>> {
    let mut pieces = Vec::new();
    let mut start = range.start;
    for line in furniture.iter().filter(|line| line.start < range.end && range.start < line.end && !kept.iter().any(|k| line.contains(k))) {
        if line.start > start {
            pieces.push(start..line.start);
        }
        start = start.max(line.end);
    }
    if start < range.end {
        pieces.push(start..range.end);
    }
    pieces
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::TextGlyph;

    /// A page of lines, one glyph per character, each `(text, x, y)` with a 10-point em.
    fn page(lines: &[(&str, f32, f32)]) -> PageText {
        let mut text = PageText::default();
        for (n, (line, x, y)) in lines.iter().enumerate() {
            for (k, c) in line.chars().enumerate() {
                let x0 = x + 6.0 * k as f32;
                let rect = [x0, *y, x0 + 6.0, y + 10.0];
                let quad = [[rect[0], rect[3]], [rect[2], rect[3]], [rect[2], rect[1]], [rect[0], rect[1]]];
                text.glyphs.push(TextGlyph { text: c.to_string(), rect, quad, direction: [1.0, 0.0] });
                text.line_of.push(n as u32);
                text.space_before.push(false);
            }
        }
        text
    }

    #[test]
    fn numbered_content_at_the_page_edges_is_kept() {
        let size = [600.0, 800.0];
        let a = page(&[("Chapter 1", 60.0, 30.0), ("Section 11", 60.0, 745.0)]);
        let b = page(&[("Chapter 2", 60.0, 30.0), ("Section 12", 60.0, 745.0)]);
        assert!(furniture(0, &a, size, &[(1, &b, size)]).is_empty());
        for (one, two) in [
            ("SECTION 11", "SECTION 12"),
            ("2024 TOTAL", "2025 TOTAL"),
            ("Dose 10 mg", "Dose 20 mg"),
            ("2024", "2025"),
            ("700", "200"),
            ("Page 7", "Page 40"),
            ("Page 7 of 50", "Page 40 of 50"),
            ("2024", "2024"),
        ] {
            let a = page(&[(one, 60., 745.)]);
            let b = page(&[(two, 60., 745.)]);
            assert!(furniture(0, &a, size, &[(1, &b, size)]).is_empty(), "{one} is content");
        }
    }

    #[test]
    fn running_heads_and_folios_repeat_with_their_figures_replaced() {
        let size = [600.0, 800.0];
        for (one, two) in [("Page 7", "Page 8"), ("Page 7 of 50", "Page 8 of 50"), ("Page 1000 of 1500", "Page 1001 of 1500")] {
            assert_eq!(furniture(0, &page(&[(one, 60., 745.)]), size, &[(1, &page(&[(two, 60., 745.)]), size)]).len(), 1);
        }
        let first = page(&[("9", 300., 745.)]);
        let second = page(&[("10", 300., 745.)]);
        assert_eq!(furniture(0, &first, size, &[(1, &second, size)]).len(), 1);
        assert!(furniture(1, &first, size, &[(0, &second, size)]).is_empty());
        let even = page(&[("ADVANCES", 60.0, 30.0), ("Body text of the article runs on", 60.0, 300.0), ("8 SCIENTIFIC 2026", 60.0, 745.0)]);
        let odd = page(&[("A heading of its own", 60.0, 30.0), ("More body text", 60.0, 300.0), ("JUNE 2026 9", 400.0, 745.0)]);
        let next_even = page(&[("ADVANCES", 60.0, 32.0), ("Other body text", 60.0, 300.0), ("10 SCIENTIFIC 2026", 60.0, 745.0)]);
        let next_odd = page(&[("JUNE 2026 11", 400.0, 745.0)]);
        assert_eq!(furniture(1, &odd, size, &[(3, &next_odd, size)]).len(), 1);
        assert!(furniture(1, &odd, size, &[(2, &next_odd, size)]).is_empty());
        assert_eq!(furniture(3, &next_odd, size, &[(1, &odd, size)]).len(), 1);
        let found = furniture(0, &even, size, &[(1, &odd, size), (2, &next_even, size)]);
        let lines = |ranges: &[Range<usize>], text: &PageText| ranges.iter().map(|r| text.text_of(r.clone())).collect::<Vec<_>>();
        assert_eq!(lines(&found, &even), ["ADVANCES", "8 SCIENTIFIC 2026"]);
        // A line that moved, or that only the page itself has, is no furniture.
        assert!(furniture(1, &odd, size, &[(0, &even, size), (2, &next_even, size)]).is_empty());
        // The body between two pieces of furniture is what a selection keeps, and a line it starts on stays.
        assert_eq!(without_furniture(0..even.glyphs.len(), &found, &[]), vec![8..40]);
        assert_eq!(without_furniture(3..even.glyphs.len(), &found, &[3]), vec![3..40]);
    }
}
