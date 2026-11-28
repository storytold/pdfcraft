//! What the Word mapping measures on a page: the text column (the section's margins, `w:pgMar`),
//! the filled box a paragraph or cell sits on (its shading, `w:shd`), and where a line sits in
//! the column (its alignment, `w:jc`).

use super::super::layout::{Fill, Page};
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
        let boxes = p.blocks.iter().filter(|b| b.rotation.abs() <= 0.1).map(|b| b.rect).chain(p.images.iter().map(|im| im.rect));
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
const SLACK: f64 = 2.0;

/// The colour of the fill `rect` sits on: of the fills that contain it (give or take [`SLACK`]),
/// the last painted of the smallest, as that is the one on top. White fills and page-sized ones
/// don't count. `None` when it sits on none.
pub(crate) fn shading(fills: &[Fill], rect: [f64; 4], page: (f64, f64)) -> Option<[f64; 3]> {
    if !rect.iter().all(|v| v.is_finite()) {
        return None;
    }
    let page_area = (page.0 * page.1).abs();
    let area = |r: [f64; 4]| (r[2] - r[0]) * (r[3] - r[1]);
    fills
        .iter()
        .enumerate()
        .filter(|(_, f)| {
            let r = f.rect;
            r.iter().all(|v| v.is_finite())
                && !f.color.iter().all(|c| *c >= WHITE)
                && !(page_area.is_finite() && page_area > 0.0 && area(r) > page_area * MAX_FILL_SHARE)
                && r[0] - SLACK <= rect[0]
                && r[1] - SLACK <= rect[1]
                && rect[2] <= r[2] + SLACK
                && rect[3] <= r[3] + SLACK
        })
        // Smallest first; of equal ones, the last painted.
        .min_by(|(i, a), (j, b)| area(a.rect).total_cmp(&area(b.rect)).then(j.cmp(i)))
        .map(|(_, f)| f.color)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Block;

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
