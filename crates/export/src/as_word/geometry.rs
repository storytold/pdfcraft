//! What the Word mapping measures on a page: the text column (the section's margins, `w:pgMar`),
//! the filled box a paragraph or cell sits on (its shading, `w:shd`), and where a line sits in
//! the column (its alignment, `w:jc`).

use super::super::layout::{Fill, Page};
use crate::typo::UPRIGHT;
use craft_wordmodel::props::Align;

/// The narrowest margin written (points): Word's own minimum is about a quarter inch, and a PDF
/// that prints to the edge still needs room for a printer.
pub(crate) const MIN_MARGIN: f64 = 18.0;
/// The widest margin written, as a share of the page side.
const MAX_MARGIN_SHARE: f64 = 0.25;

/// The four margins `[top, right, bottom, left]` (points) that hold every body item of `pages`
/// (blocks and images): the smallest gap each side leaves on any page, at least [`MIN_MARGIN`].
/// `None` when the pages have no body items to measure (the export keeps its default).
pub(crate) fn margins(pages: &[&Page]) -> Option<[f64; 4]> {
    let mut m = [f64::INFINITY; 4];
    let mut any = false;
    for p in pages {
        if !(p.width.is_finite() && p.height.is_finite() && p.width > 0.0 && p.height > 0.0) {
            continue;
        }
        let boxes = p.blocks.iter().filter(|b| b.rotation.abs() <= UPRIGHT).map(|b| b.rect).chain(p.images.iter().map(|im| im.rect));
        // Only what lies on the page says where its margins are; text placed off it does not.
        let on_page = |r: &[f64; 4]| {
            r.iter().all(|v| v.is_finite()) && 0.0 <= r[0] && r[0] < r[2] && r[2] <= p.width && 0.0 <= r[1] && r[1] < r[3] && r[3] <= p.height
        };
        for r in boxes.filter(on_page) {
            any = true;
            m[0] = m[0].min(p.height - r[3]);
            m[1] = m[1].min(p.width - r[2]);
            m[2] = m[2].min(r[1]);
            m[3] = m[3].min(r[0]);
        }
    }
    let (w, h) = pages
        .iter()
        .filter(|p| p.width.is_finite() && p.height.is_finite())
        .fold((f64::INFINITY, f64::INFINITY), |(w, h), p| (w.min(p.width), h.min(p.height)));
    any.then(|| {
        let cap = |side: f64| (side * MAX_MARGIN_SHARE).max(MIN_MARGIN);
        [m[0].clamp(MIN_MARGIN, cap(h)), m[1].clamp(MIN_MARGIN, cap(w)), m[2].clamp(MIN_MARGIN, cap(h)), m[3].clamp(MIN_MARGIN, cap(w))]
    })
}

/// A fill this close to white (each component) is paper, not shading.
const WHITE: f64 = 0.96;
/// A fill covering more than this share of the page is a page background, not a box.
const MAX_FILL_SHARE: f64 = 0.6;
/// How far (points) a text box may stick out of the fill it sits on: glyph boxes include ascenders
/// and descenders that a tight band leaves out.
pub(crate) const SLACK: f64 = 2.0;

/// The colour of the fill `rect` sits on: of the fills that contain it (give or take [`SLACK`]),
/// the last painted of the smallest, as that is the one on top. White fills and page-sized ones
/// don't count. `None` when it sits on none.
pub(crate) fn shading(fills: &[Fill], rect: [f64; 4], page: (f64, f64)) -> Option<[f64; 3]> {
    if !rect.iter().all(|v| v.is_finite()) {
        return None;
    }
    let page_area = (page.0 * page.1).abs();
    let area = |r: [f64; 4]| (r[2] - r[0]) * (r[3] - r[1]);
    let white = |f: &Fill| f.color.iter().all(|c| *c >= WHITE);
    // The fills that touch it and are not the page, in painting order.
    let near: Vec<&Fill> = fills
        .iter()
        .filter(|f| {
            let r = f.rect;
            r.iter().all(|v| v.is_finite())
                && !(page_area.is_finite() && page_area > 0.0 && area(r) > page_area * MAX_FILL_SHARE)
                && r[0] < rect[2]
                && rect[0] < r[2]
                && r[1] < rect[3]
                && rect[1] < r[3]
        })
        .collect();
    if let Some(f) = band_fill(&near, rect) {
        return Some(f.color);
    }
    // A box painted in strips (a cell's padding bands and a box behind each line, as Word
    // writes them): every point of a 3 × 3 grid over the text under one colour, the last fill
    // painted at each point.
    let inset = |lo: f64, hi: f64| (lo + SLACK).min((lo + hi) / 2.0);
    let (x0, x1) = (inset(rect[0], rect[2]), -inset(-rect[2], -rect[0]));
    let (y0, y1) = (inset(rect[1], rect[3]), -inset(-rect[3], -rect[1]));
    let mut colour: Option<[f64; 3]> = None;
    for x in [x0, (x0 + x1) / 2.0, x1] {
        for y in [y0, (y0 + y1) / 2.0, y1] {
            let top = near.iter().rev().find(|f| f.rect[0] <= x && x <= f.rect[2] && f.rect[1] <= y && y <= f.rect[3])?;
            if white(top) || colour.is_some_and(|c| c != top.color) {
                return None;
            }
            colour = Some(top.color);
        }
    }
    colour
}

/// Of `near`, the fills that touch `rect` and are not the page, in painting order, the one `rect`
/// lies wholly on (give or take [`SLACK`]) that shows: the last painted, which covers the ones
/// before it wherever `rect` is. `None` when that one is white.
fn band_fill<'a>(near: &[&'a Fill], rect: [f64; 4]) -> Option<&'a Fill> {
    let white = |f: &Fill| f.color.iter().all(|c| *c >= WHITE);
    let holds = |r: [f64; 4]| r[0] - SLACK <= rect[0] && r[1] - SLACK <= rect[1] && rect[2] <= r[2] + SLACK && rect[3] <= r[3] + SLACK;
    let top = near.iter().rev().find(|f| holds(f.rect))?;
    (!white(top)).then_some(*top)
}

/// The box of the filled band `rect` lies wholly on, as [`shading`] finds its colour; `None`
/// when it lies on none.
pub(crate) fn band(fills: &[Fill], rect: [f64; 4], page: (f64, f64)) -> Option<[f64; 4]> {
    if !rect.iter().all(|v| v.is_finite()) {
        return None;
    }
    let page_area = (page.0 * page.1).abs();
    let area = |r: [f64; 4]| (r[2] - r[0]) * (r[3] - r[1]);
    let near: Vec<&Fill> = fills
        .iter()
        .filter(|f| {
            let r = f.rect;
            r.iter().all(|v| v.is_finite())
                && !(page_area.is_finite() && page_area > 0.0 && area(r) > page_area * MAX_FILL_SHARE)
                && r[0] < rect[2]
                && rect[0] < r[2]
                && r[1] < rect[3]
                && rect[1] < r[3]
        })
        .collect();
    band_fill(&near, rect).map(|f| f.rect)
}

/// The thickest a strip along a band's edge is (points), and the most of the band's height it
/// takes: a rule painted over the band's edge, not a second band.
const MAX_STRIP: f64 = 6.0;
const MAX_STRIP_SHARE: f64 = 0.25;

/// A rule painted along the bottom edge of `band` (`top`: its top edge), as a thin fill in
/// another colour lying over that edge across the band's width (a line of an accent colour
/// under a title band): its colour and thickness. Without it the band's border takes the band's own colour
/// and the rule is lost.
pub(crate) fn edge_strip(fills: &[Fill], band: [f64; 4], top: bool) -> Option<([f64; 3], f64)> {
    let height = band[3] - band[1];
    let width = band[2] - band[0];
    if !band.iter().all(|v| v.is_finite()) || height <= 0.0 || width <= 0.0 {
        return None;
    }
    let edge = if top { band[3] } else { band[1] };
    fills
        .iter()
        .rev()
        .filter(|f| {
            let r = f.rect;
            let thick = r[3] - r[1];
            let at_edge = if top { (r[3] - edge).abs() <= SLACK } else { (r[1] - edge).abs() <= SLACK };
            r.iter().all(|v| v.is_finite())
                && thick > 0.0
                && thick <= MAX_STRIP.min(MAX_STRIP_SHARE * height)
                && at_edge
                && r[0] <= band[0] + SLACK
                && r[2] >= band[2] - SLACK
                && r[2] - r[0] <= width + 2.0 * SLACK
        })
        .find(|f| f.rect != band)
        .map(|f| (f.color, f.rect[3] - f.rect[1]))
}

/// How far (points, at least) a line's centre may be from the column's and still be centred.
const CENTRE_SLACK: f64 = 4.0;

/// How far (points) inside the column's left edge a line must start, and its right edge end, to
/// be centred rather than a full line: a left-aligned line starts at the edge.
const EDGE_SLACK: f64 = 2.0;

/// The alignment of a one-line paragraph or picture with box `rect` in the column `[left, right]`:
/// centred when its centre is the column's and it keeps clear of both edges (a centred line
/// almost as wide as the column too), right-aligned when it ends at the right edge and starts
/// well inside. `None` for left (the default).
pub(crate) fn align(rect: [f64; 4], column: (f64, f64)) -> Option<Align> {
    let (left, right) = column;
    let width = right - left;
    if !(rect.iter().all(|v| v.is_finite()) && width.is_finite() && width > 0.0) {
        return None;
    }
    let indent = rect[0] - left;
    let centre_gap = ((rect[0] + rect[2]) / 2.0 - (left + right) / 2.0).abs();
    if indent > EDGE_SLACK && right - rect[2] > EDGE_SLACK && centre_gap <= CENTRE_SLACK.max(width * 0.015) {
        Some(Align::Center)
    } else if indent > width * 0.3 && (right - rect[2]).abs() <= CENTRE_SLACK {
        Some(Align::Right)
    } else {
        None
    }
}

/// How far from its cell's edges, as a share of the cell's width, text must keep on both sides to
/// be centred in it: a left-aligned cell's text starts at the cell's padding.
const CELL_CLEAR: f64 = 0.1;

/// How far (share of the cell's width) a one-line cell's centre may be from the cell's: a PDF
/// writer measures the spaces after a label as part of its box.
const CELL_CENTRE: f64 = 0.06;

/// The alignment of a one-line cell's text with box `rect` in the cell `[left, right]`: centred
/// when it keeps well clear of both edges ([`CELL_CLEAR`]) around the cell's centre
/// ([`CELL_CENTRE`]), right-aligned when it ends at the right edge and starts well inside, as
/// [`align`] says. `None` for left.
pub(crate) fn cell_align(rect: [f64; 4], cell: (f64, f64)) -> Option<Align> {
    let (left, right) = cell;
    let width = right - left;
    if !(rect.iter().all(|v| v.is_finite()) && width.is_finite() && width > 0.0) {
        return None;
    }
    let clear = (rect[0] - left).min(right - rect[2]) > CELL_CLEAR * width;
    let centre_gap = ((rect[0] + rect[2]) / 2.0 - (left + right) / 2.0).abs();
    if clear && centre_gap <= (CELL_CENTRE * width).max(CENTRE_SLACK) {
        Some(Align::Center)
    } else {
        align(rect, cell).filter(|a| *a == Align::Right)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Block;

    /// The fill that shows behind text is the last painted under it: a white box painted over a
    /// blue one hides it, and a small box painted over a large one gives its colour.
    #[test]
    fn the_fill_painted_last_shades_the_text() {
        let page = (612.0, 792.0);
        let text = [100.0, 500.0, 200.0, 512.0];
        let blue = Fill { rect: [90.0, 490.0, 210.0, 520.0], color: [0.2, 0.4, 0.8] };
        let white = Fill { rect: [80.0, 480.0, 300.0, 530.0], color: [1.0; 3] };
        let grey = Fill { rect: [70.0, 470.0, 320.0, 540.0], color: [0.5; 3] };
        assert_eq!(band(&[blue, white], text, page), None);
        assert_eq!(band(&[white, blue], text, page), Some(blue.rect));
        assert_eq!(band(&[grey, blue], text, page), Some(blue.rect));
        assert_eq!(band(&[blue, grey], text, page), Some(grey.rect));
    }

    #[test]
    fn margins_hold_every_body_item_within_word_limits() {
        let b = |r: [f64; 4]| Block { rect: r, size: 10.0, ..Block::default() };
        let p = Page { width: 612.0, height: 792.0, blocks: vec![b([47.0, 700.0, 565.0, 712.0]), b([60.0, 40.0, 200.0, 50.0])], ..Page::default() };
        assert_eq!(margins(&[&p]), Some([80.0, 47.0, 40.0, 47.0]));
        // Text at the very edge still gets the minimum margin; an empty page measures nothing.
        let edge = Page { blocks: vec![b([0.0, 0.0, 612.0, 792.0])], ..p.clone() };
        assert_eq!(margins(&[&edge]), Some([MIN_MARGIN; 4]));
        assert_eq!(margins(&[&Page { width: 612.0, height: 792.0, ..Page::default() }]), None);
        let hostile = Page { width: f64::NAN, ..p };
        assert_eq!(margins(&[&hostile]), None);
    }

    #[test]
    fn a_paragraph_takes_the_smallest_fill_under_it() {
        let navy = Fill { rect: [40.0, 600.0, 570.0, 660.0], color: [0.1, 0.2, 0.3] };
        let cell = Fill { rect: [40.0, 600.0, 300.0, 630.0], color: [0.9, 0.95, 1.0] };
        let paper = Fill { rect: [40.0, 100.0, 570.0, 200.0], color: [1.0; 3] };
        let page_bg = Fill { rect: [0.0, 0.0, 612.0, 792.0], color: [0.2; 3] };
        let fills = [page_bg, navy, cell, paper];
        let size = (612.0, 792.0);
        assert_eq!(shading(&fills, [50.0, 640.0, 400.0, 655.0], size), Some([0.1, 0.2, 0.3]));
        assert_eq!(shading(&fills, [50.0, 605.0, 200.0, 625.0], size), Some([0.9, 0.95, 1.0]));
        assert_eq!(shading(&fills, [50.0, 150.0, 200.0, 160.0], size), None, "white paper is no shading");
        assert_eq!(shading(&fills, [50.0, 300.0, 200.0, 310.0], size), None, "a page-sized fill is the background");
        assert_eq!(shading(&fills, [f64::NAN, 0.0, 1.0, 1.0], size), None);
    }

    /// A cell background painted in strips (padding bands and a box behind each line, as Word
    /// writes it) shades the cell's two lines of text; a white box over part of it does not.
    #[test]
    fn a_box_painted_in_strips_shades_the_text_on_it() {
        let blue = [0.553, 0.702, 0.886];
        let strip = |rect: [f64; 4]| Fill { rect, color: blue };
        let fills = [
            strip([84.8, 632.6, 161.5, 647.5]),
            strip([84.8, 591.4, 90.0, 632.6]),
            strip([156.4, 591.4, 161.5, 632.6]),
            strip([84.8, 576.5, 161.5, 591.4]),
            strip([90.0, 618.0, 156.4, 632.6]),
            strip([90.0, 603.4, 156.4, 618.0]),
            strip([90.0, 591.4, 156.4, 603.4]),
        ];
        let size = (612.0, 792.0);
        let two_lines = [90.0, 600.0, 140.0, 626.0];
        assert_eq!(shading(&fills, two_lines, size), Some(blue));
        let mut covered = fills.to_vec();
        covered.push(Fill { rect: [88.0, 610.0, 158.0, 640.0], color: [1.0; 3] });
        assert_eq!(shading(&covered, two_lines, size), None, "white paper over the strips");
        assert_eq!(shading(&fills[..4], two_lines, size), None, "the frame alone leaves the text unshaded");
    }

    #[test]
    fn centred_and_right_aligned_lines_are_told_apart() {
        let column = (47.0, 565.0);
        assert_eq!(align([200.0, 0.0, 412.0, 10.0], column), Some(Align::Center));
        assert_eq!(align([47.0, 0.0, 565.0, 10.0], column), None, "a full line is left");
        // Centred and nearly as wide as the column (a band's line), 9 pt clear of each edge.
        assert_eq!(align([56.0, 0.0, 556.0, 10.0], column), Some(Align::Center), "a wide centred line");
        assert_eq!(align([48.0, 0.0, 563.0, 10.0], column), None, "a line flush with the edges is left");
        assert_eq!(align([400.0, 0.0, 565.0, 10.0], column), Some(Align::Right));
        assert_eq!(align([60.0, 0.0, 120.0, 10.0], column), None);
        assert_eq!(align([0.0; 4], (5.0, 5.0)), None);
    }
}
