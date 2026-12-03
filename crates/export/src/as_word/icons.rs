//! Icons set in the text: a small picture, or a small group of artwork with at most a word or two
//! on it (a "tip" or "caution" sign), that the text beside it wraps around. Word keeps such an
//! icon where the PDF has it, a float the paragraph beside it wraps around, rather than a picture
//! of its own paragraph after that text.

use super::{MIN_FIGURE_SIDE, is_label, layout_number};
use crate::layout::{Block, Image, Item, first_row};
use crate::typo::UPRIGHT;
use craft_wordmodel::InlineObject;
use craft_wordmodel::para::{Anchor, Float, Wrap};

/// Text beside an icon starts or ends within this many times its size of the icon's edge.
const BESIDE_GAP: f64 = 2.5;
/// An icon's own text is at most this many characters a block ("TIP", "CAUTION", "!").
const MAX_ICON_CHARS: usize = 12;
/// At most this many blocks are looked at for text beside an icon.
const MAX_BESIDE_BLOCKS: usize = 4_000;
/// The room (points) Word keeps between an icon and the text it wraps.
const ICON_DIST: f32 = 4.0;

/// Whether `r` is an icon's box: finite, not empty, and smaller than a figure each way.
fn icon_sized(r: [f64; 4]) -> bool {
    r.iter().all(|v| v.is_finite()) && r[2] > r[0] && r[3] > r[1] && r[2] - r[0] < MIN_FIGURE_SIDE && r[3] - r[1] < MIN_FIGURE_SIDE
}

/// The boxes of the rows `b` draws: its own box when they are not known.
fn rows(b: &Block) -> &[[f64; 4]] {
    if b.row_boxes.is_empty() { std::slice::from_ref(&b.rect) } else { b.row_boxes.as_slice() }
}

/// Whether block `b` is on a line beside `region`: one of its rows overlaps the region's height
/// and starts just right of it or ends just left of it.
fn beside(b: &Block, region: [f64; 4]) -> bool {
    let gap = BESIDE_GAP * b.size.max(1.0);
    rows(b).iter().any(|r| {
        let level = r[1] < region[3] && region[1] < r[3];
        let right = r[0] >= region[2] - 1.0 && r[0] <= region[2] + gap;
        let left = r[2] <= region[0] + 1.0 && r[2] >= region[0] - gap;
        level && (right || left)
    })
}

/// Whether the block lies mostly inside `region`.
fn inside(b: &Block, region: [f64; 4]) -> bool {
    let r = b.rect;
    let shared = (r[2].min(region[2]) - r[0].max(region[0])).max(0.0) * (r[3].min(region[3]) - r[1].max(region[1])).max(0.0);
    let area = (r[2] - r[0]).max(0.0) * (r[3] - r[1]).max(0.0);
    area > 0.0 && shared >= 0.5 * area
}

/// Which of `regions` of `page`, groups of artwork it places (form XObjects), are icons set in
/// the text: smaller than a figure each way, holding at most a few short labels and no other
/// text, with text that is not its own beside it and none over it, on a page that flows
/// ([`super::positioned`]). A writer then pictures each such region with its labels, adds the
/// picture to `page.images` at the region and leaves out the page's blocks, boxes and lines
/// inside it. Past [`MAX_ICONS`] regions, the rest are not icons.
pub fn drawn_icons(page: &crate::layout::Page, regions: &[[f64; 4]]) -> Vec<bool> {
    let mut out: Vec<bool> = regions.iter().enumerate().map(|(k, r)| k < MAX_ICONS && icon_at(page, *r)).collect();
    // A page kept as positioned text keeps its icons where they are, as it is.
    if out.contains(&true) && super::positioned(page) {
        out.iter_mut().for_each(|x| *x = false);
    }
    out
}

/// At most this many icons of a page are looked at.
pub(super) const MAX_ICONS: usize = 200;

/// At most this many items (paragraphs, table cells) a page's pictures are compared with to find
/// their icons, matched or not: past it, the pictures left stay in the flow.
const ICON_BUDGET: usize = 1_000_000;

/// [`drawn_icons`] for one region, the page's layout aside.
fn icon_at(page: &crate::layout::Page, region: [f64; 4]) -> bool {
    if !icon_sized(region) {
        return false;
    }
    let mut own = 0usize;
    let mut text_beside = false;
    for b in page.blocks.iter().take(MAX_BESIDE_BLOCKS) {
        if inside(b, region) {
            if !is_label(b) || b.text.trim().chars().count() > MAX_ICON_CHARS {
                return false;
            }
            own += 1;
        } else if rows(b).iter().any(|r| super::overlaps(*r, region)) {
            // Text running over the icon: Word could not wrap it around a picture there.
            return false;
        } else {
            text_beside |= beside(b, region);
        }
    }
    own <= 3 && text_beside
}

/// Whether picture `im` of `page` is an icon the text wraps around: smaller than a figure each
/// way, upright, with no row of text over it and a row beside it. At most [`MAX_BESIDE_BLOCKS`]
/// blocks are looked at.
pub(super) fn wrapped(page: &crate::layout::Page, im: &Image) -> bool {
    if !icon_sized(im.rect) || im.rotation.abs() > UPRIGHT {
        return false;
    }
    let blocks = || page.blocks.iter().take(MAX_BESIDE_BLOCKS);
    blocks().all(|b| !rows(b).iter().any(|r| super::overlaps(*r, im.rect))) && blocks().any(|b| beside(b, im.rect))
}

/// The icons among `items` and the paragraph each sits beside, as (picture's item, paragraph's
/// item, picture): a picture smaller than a figure each way ([`icon_sized`]), upright, and a paragraph
/// one of whose lines is beside it. The first such paragraph in reading order takes it.
pub(super) fn icon_paragraphs<'a>(items: &[Item<'a>]) -> Vec<(usize, usize, &'a Image)> {
    let mut out = Vec::new();
    let mut budget = ICON_BUDGET;
    for (k, it) in items.iter().enumerate() {
        let Item::Img(im) = it else { continue };
        if out.len() >= MAX_ICONS {
            break;
        }
        if !icon_sized(im.rect) || im.rotation.abs() > UPRIGHT {
            continue;
        }
        let mut spent = false;
        let para = items.iter().take(MAX_BESIDE_BLOCKS).position(|it| match it {
            Item::Para(runs, _) => runs.iter().any(|r| {
                crate::layout::count_lookup_steps(1);
                spent |= !crate::flow::step(&mut budget);
                !spent && beside(r.block, im.rect)
            }),
            _ => false,
        });
        if spent {
            break;
        }
        if let Some(p) = para {
            out.push((k, p, *im));
        }
    }
    out
}

/// An icon set in a table's cell: the table's item, the row and the grid column of the cell, and
/// whether it goes before the cell's text (it stands left of the text's middle).
pub(super) struct CellIcon<'a> {
    pub(super) table: usize,
    pub(super) row: usize,
    pub(super) column: usize,
    pub(super) before: bool,
    pub(super) image: &'a Image,
}

/// The icons among `items` that sit in a table's row, not beside a paragraph (`taken`, by item):
/// a checkbox before an answer, an arrow after it, a stop sign beside it in a flow chart set as a
/// table. Each goes with the cell of its row nearest it: inside the cell's text, or the cell whose
/// text ends or starts closest to it, within the table's width. A row is the height its cells'
/// text spans; an icon in no row's height stays a picture of its own.
pub(super) fn icon_cells<'a>(items: &[Item<'a>], taken: &[usize]) -> Vec<(usize, CellIcon<'a>)> {
    let mut out = Vec::new();
    let tables: Vec<(usize, &crate::layout::Table)> =
        items.iter().enumerate().take(MAX_BESIDE_BLOCKS).filter_map(|(k, it)| if let Item::Table(t) = it { Some((k, t)) } else { None }).collect();
    if tables.is_empty() {
        return out;
    }
    let finite = |r: &[f64; 4]| r.iter().all(|v| v.is_finite()) && r[2] >= r[0] && r[3] >= r[1];
    let mut budget = ICON_BUDGET;
    for (k, it) in items.iter().enumerate() {
        let Item::Img(im) = it else { continue };
        if out.len() >= MAX_ICONS {
            break;
        }
        if taken.contains(&k) || !icon_sized(im.rect) || im.rotation.abs() > UPRIGHT {
            continue;
        }
        let r = im.rect;

        let (mid_x, mid_y) = ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
        // (distance, table item, row, column, before)
        let mut best: Option<(f64, usize, usize, usize, bool)> = None;
        for (ti, t) in &tables {
            if !finite(&t.rect) || mid_x < t.rect[0] - MIN_FIGURE_SIDE || mid_x > t.rect[2] + MIN_FIGURE_SIDE {
                continue;
            }
            for (ri, row) in t.rows.iter().enumerate().take(MAX_BESIDE_BLOCKS) {
                let mut column = 0usize;
                for c in row {
                    crate::layout::count_lookup_steps(1);
                    if !crate::flow::step(&mut budget) {
                        return out;
                    }
                    let slot = column;
                    column = column.saturating_add(c.span.max(1));
                    let cr = c.rect;
                    if c.text.trim().is_empty() || c.merged || !finite(&cr) || mid_y < cr[1] || mid_y > cr[3] {
                        continue;
                    }
                    let distance = if mid_x < cr[0] {
                        cr[0] - r[2]
                    } else if mid_x > cr[2] {
                        r[0] - cr[2]
                    } else {
                        0.0
                    }
                    .max(0.0);
                    if best.is_none_or(|b| distance < b.0) {
                        best = Some((distance, *ti, ri, slot, mid_x < (cr[0] + cr[2]) / 2.0));
                    }
                }
            }
        }
        if let Some((_, table, row, column, before)) = best {
            out.push((k, CellIcon { table, row, column, before, image: im }));
        }
    }
    out
}

/// Icon `im` set in a line of text, as large as the PDF draws it.
pub(super) fn inline_icon(media: String, im: &Image) -> InlineObject {
    let (w, h) = (layout_number(im.rect[2] - im.rect[0]).max(1.0), layout_number(im.rect[3] - im.rect[1]).max(1.0));
    InlineObject::Image {
        media,
        w: w as f32,
        h: h as f32,
        alt: String::new(),
        float: Float::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    }
}

/// The top (y up) of a paragraph's first line: the highest top of the first rows of `runs`.
pub(super) fn first_top(runs: &[crate::layout::Run]) -> Option<f64> {
    runs.iter().map(|r| first_row(r.block)[3]).filter(|y| y.is_finite()).reduce(f64::max)
}

/// Icon `im` as a float the paragraph wraps around, placed as the PDF places it: from the left of
/// the column at `column_left`, and down from the paragraph's first line, whose top is `top`.
pub(super) fn icon_float(media: String, im: &Image, column_left: f64, top: f64) -> InlineObject {
    let (w, h) = (layout_number(im.rect[2] - im.rect[0]).max(1.0), layout_number(im.rect[3] - im.rect[1]).max(1.0));
    let float = Float {
        wrap: Wrap::Square,
        h_rel: Anchor::Column,
        v_rel: Anchor::Paragraph,
        x: layout_number(im.rect[0] - column_left) as f32,
        y: layout_number(top - im.rect[3]) as f32,
        dist: ICON_DIST,
        ..Float::default()
    };
    InlineObject::Image { media, w: w as f32, h: h as f32, alt: String::new(), float, crop: [0.0; 4], fx: Default::default(), ole: None }
}
