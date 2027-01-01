//! Remove White Margins (Acrobat: Set Page Boxes ▸ Margin Controls, "Crops the page to the artwork
//! boundary"): the bounds of what a page shows that is not white.
//!
//! The page is rendered and its non-white pixels are measured, so everything that decides what is
//! visible counts as the renderer decides it: clipping, white fills (which stay margin), images,
//! and comments (a crop must not hide one). Layers are measured in the document's own default
//! state, not the view's: the crop is saved into the file, and others open it with those defaults.
//!
//! A page of up to 64 Mpx at 2 px/pt is measured whole at that resolution. A larger one is first looked at in 64 Mpx
//! at a lower resolution, which only says where something may show: every block of it that is not one even, near-white
//! tone. Those blocks are then measured at 2 px/pt from each side inwards until the content is reached, so off-white
//! paper stays margin and a mark is judged by the same rule as on a small page. A page this can't finish within its
//! limits keeps its box and is reported as unmeasured; a blank page is measured, not unmeasured.
//!
//! Limit, measured with black squares where they tint their pixels least: one of 0.15 pt or more is never cropped away
//! on a page of up to 7200 x 7200 pt, 0.3 pt on 14400 x 14400 pt, 0.6 pt on 28800 x 28800 pt, and so on with the
//! page's side. A smaller mark (and a lighter one proportionally larger) can tint too little of its pixels to be seen.

use std::sync::Arc;

use pdfcraft_render::{PageInfo, PageRenderer, ReadingColors, RenderConfig, RenderRequest, RenderWarning, RenderedPage, Tile};

use crate::{DocId, Document, Edit, EditError, PageBox, Session, guard};

/// Device pixels per point the page is measured at: half a point is finer than anyone sets a margin.
const SCALE: f32 = 2.0;
/// The most pixels of a page looked at in one pass; a page needing more at [`SCALE`] is first
/// looked at in a lower resolution that fits.
const MAX_PIXELS: f64 = 64_000_000.0;
/// The most pixels measured at [`SCALE`] on a page first looked at in a lower resolution.
const MAX_CLOSE_PIXELS: i64 = 128_000_000;
/// The most tiles drawn for one page (each draws the page's content again).
const MAX_TILES: i64 = 256;
/// The renderer draws tiles at no lower scale than this: a page needing one is not measured.
const MIN_SCALE: f32 = 0.01;
/// The side of the largest tile the renderer draws; a multiple of [`BLOCK`].
const TILE: i64 = 4096;
/// The side, in pixels, of the blocks the first look at a large page is judged in.
const BLOCK: i64 = 8;
/// A pixel this light in every channel is margin (anti-aliasing and near-white paper noise): the one
/// paper rule, at every page size.
const WHITE: u8 = 250;
/// The most a channel varies over a block that is still one even tone. At a lower resolution a small
/// dark mark barely tints its pixels, so it is told from off-white paper by standing out, not by its tone.
const EVEN: u8 = 1;

/// A rectangle of device pixels, `[x0, y0, x1, y1)`.
type Px = [i64; 4];

/// A page that could not be measured whole, or whose measuring was stopped: it keeps its box.
struct Unmeasured;

/// How many pieces of `side` it takes to cover `length`.
fn pieces(length: i64, side: i64) -> i64 {
    length.saturating_add(side - 1) / side
}

/// The box around both.
fn union(a: Option<Px>, b: Option<Px>) -> Option<Px> {
    match (a, b) {
        (Some(a), Some(b)) => Some([a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]),
        (a, b) => a.or(b),
    }
}

thread_local! {
    /// How many renders measuring has started on this thread: how a test sees that an edit refused
    /// up front never began measuring.
    static RENDERS_STARTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The renders measuring has started on the calling thread so far (for tests).
#[doc(hidden)]
pub fn measuring_renders_started() -> usize {
    RENDERS_STARTED.with(std::cell::Cell::get)
}

/// Render `page` at `scale` (a `tile` of it, or all) and check the result shows all of it.
fn render_whole(r: &mut PageRenderer, page: usize, scale: f32, tile: Option<Tile>) -> Result<RenderedPage, Unmeasured> {
    RENDERS_STARTED.with(|n| n.set(n.get().saturating_add(1)));
    let shot = guard(|| r.render(RenderRequest { page, scale, tile, ..Default::default() })).map_err(|_| Unmeasured)?;
    // A render that left content out (a limit, a picture it could not decode or whose colour table
    // is unusable) shows less than the page holds: cropping to it could hide what it left out, so
    // the page keeps its box.
    let left_out =
        |w: &RenderWarning| matches!(w, RenderWarning::ContentTruncated | RenderWarning::ImageNotDecoded | RenderWarning::MalformedIndexedImage);
    if shot.error.is_some() || shot.width == 0 || shot.height == 0 || shot.warnings.iter().any(left_out) {
        return Err(Unmeasured);
    }
    Ok(shot)
}

/// The bounds of the pixels of `shot` darker than [`WHITE`] in some channel, in the page's pixels
/// (the shot starts at `origin`).
fn ink_bounds(shot: &RenderedPage, origin: [i64; 2]) -> Option<Px> {
    let width = shot.width as usize;
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    for (i, px) in shot.rgba.as_chunks::<4>().0.iter().enumerate() {
        if px[..3].iter().all(|c| *c >= WHITE) {
            continue;
        }
        let (col, row) = (i % width, i / width);
        x0 = x0.min(col);
        y0 = y0.min(row);
        x1 = x1.max(col + 1);
        y1 = y1.max(row + 1);
    }
    (x0 < x1 && y0 < y1).then(|| [x0, y0, x1, y1].map(|v| v as i64)).map(|b| [b[0] + origin[0], b[1] + origin[1], b[2] + origin[0], b[3] + origin[1]])
}

/// The blocks of the first look at a large page in which something may show.
struct Blocks {
    cols: i64,
    rows: i64,
    /// The least and greatest value of each channel, by row.
    tones: Vec<([u8; 3], [u8; 3])>,
}

impl Blocks {
    fn new(size: [i64; 2]) -> Self {
        let (cols, rows) = (pieces(size[0], BLOCK), pieces(size[1], BLOCK));
        let count = usize::try_from(cols.saturating_mul(rows)).unwrap_or(0);
        Self { cols, rows, tones: vec![([255; 3], [0; 3]); count] }
    }

    /// Take in a tile whose `origin` is on the corner of a block.
    fn add(&mut self, shot: &RenderedPage, origin: [i64; 2]) {
        for (y, line) in (origin[1]..).zip(shot.rgba.chunks((shot.width as usize).saturating_mul(4).max(4))) {
            let first = (y / BLOCK) * self.cols + origin[0] / BLOCK;
            for (at, run) in (first..).zip(line.chunks(BLOCK as usize * 4)) {
                let Some((lo, hi)) = usize::try_from(at).ok().and_then(|at| self.tones.get_mut(at)) else { continue };
                // Mostly paper: a run of one tone is taken in as one pixel.
                let even = run.get(4..) == run.get(..run.len().saturating_sub(4));
                for px in run.as_chunks::<4>().0.iter().take(if even { 1 } else { usize::MAX }) {
                    for ((lo, hi), v) in lo.iter_mut().zip(hi.iter_mut()).zip(px) {
                        *lo = (*lo).min(*v);
                        *hi = (*hi).max(*v);
                    }
                }
            }
        }
    }

    /// Whether something may show in the block: it is darker than paper, or not one even tone.
    fn may_show(&self, col: i64, row: i64) -> bool {
        let tone = usize::try_from(row * self.cols + col).ok().and_then(|at| self.tones.get(at));
        tone.is_some_and(|(lo, hi)| lo.iter().zip(hi).any(|(lo, hi)| *lo < WHITE || hi.saturating_sub(*lo) > EVEN))
    }

    /// The first and last (exclusive) block along `line` (a column for `axis` 0, a row for 1), within `across`, in which something may show.
    fn span(&self, axis: usize, line: i64, across: [i64; 2]) -> Option<[i64; 2]> {
        let mut marked = (across[0]..across[1]).filter(|k| if axis == 0 { self.may_show(line, *k) } else { self.may_show(*k, line) });
        let first = marked.next()?;
        Some([first, marked.next_back().unwrap_or(first) + 1])
    }
}

/// One page being measured, and what may still be spent on it.
struct Measure<'a> {
    r: &'a mut PageRenderer,
    page: usize,
    tiles: i64,
    /// Pixels left to measure at [`SCALE`] after a first look.
    close_pixels: i64,
    /// Asked between tiles; `false` stops the measuring.
    keep_going: &'a mut dyn FnMut() -> bool,
}

impl Measure<'_> {
    /// Draw `region` of the page at `scale`, tile by tile, handing each to `each` with its origin.
    fn draw(&mut self, region: Px, scale: f32, mut each: impl FnMut(&RenderedPage, [i64; 2])) -> Result<(), Unmeasured> {
        let (across, down) = (pieces(region[2] - region[0], TILE), pieces(region[3] - region[1], TILE));
        if across.saturating_mul(down) > MAX_TILES - self.tiles {
            return Err(Unmeasured);
        }
        for y in (region[1]..region[3]).step_by(TILE as usize) {
            for x in (region[0]..region[2]).step_by(TILE as usize) {
                if self.tiles > 0 && !(self.keep_going)() {
                    return Err(Unmeasured);
                }
                self.tiles += 1;
                let (w, h) = ((region[2] - x).min(TILE), (region[3] - y).min(TILE));
                let tile =
                    Tile { x: u32::try_from(x).map_err(|_| Unmeasured)?, y: u32::try_from(y).map_err(|_| Unmeasured)?, w: w as u32, h: h as u32 };
                each(&render_whole(self.r, self.page, scale, Some(tile))?, [x, y]);
            }
        }
        Ok(())
    }

    /// The bounds of what shows in `region` of the page at [`SCALE`].
    fn close_bounds(&mut self, region: Px) -> Result<Option<Px>, Unmeasured> {
        let mut found = None;
        self.draw(region, SCALE, |shot, origin| found = union(found, ink_bounds(shot, origin)))?;
        Ok(found)
    }

    /// The bounds, in pixels at [`SCALE`], of what shows on a `size` pixel page too large to measure whole there.
    fn large_bounds(&mut self, (w, h): (f32, f32), size: [i64; 2], coarse: f32) -> Result<Option<Px>, Unmeasured> {
        let first = [w, h].map(|pt| (f64::from(pt) * f64::from(coarse)).ceil().max(1.0) as i64);
        if pieces(first[0], TILE).saturating_mul(pieces(first[1], TILE)) > MAX_TILES {
            return Err(Unmeasured);
        }
        let mut blocks = Blocks::new(first);
        self.draw([0, 0, first[0], first[1]], coarse, |shot, origin| blocks.add(shot, origin))?;
        let grid = Grid { blocks, size, per_px: f64::from(SCALE) / f64::from(coarse) };
        let mut found = None;
        for (axis, from_end) in [(0, false), (0, true), (1, false), (1, true)] {
            found = self.inwards(&grid, axis, from_end, found)?;
            if found.is_none() {
                break;
            }
        }
        Ok(found)
    }

    /// Widens `found` by what shows on one side of it: the blocks in which something may show are measured at
    /// [`SCALE`] from that side of the page inwards, in strips that double in width, until `found` reaches them.
    fn inwards(&mut self, grid: &Grid, axis: usize, from_end: bool, mut found: Option<Px>) -> Result<Option<Px>, Unmeasured> {
        let lines = if axis == 0 { grid.blocks.cols } else { grid.blocks.rows };
        let across = grid.across(axis, found);
        let (mut at, mut width) = (0, 1);
        while at < lines {
            // The `k`th line from this side.
            let line = |k: i64| if from_end { lines - 1 - k } else { k };
            if grid.blocks.span(axis, line(at), across).is_none() {
                at += 1;
                continue;
            }
            if found.is_some_and(|f| grid.reached(f, axis, from_end, line(at))) {
                break;
            }
            let end = (at + width).min(lines);
            let spans = (at..end).filter_map(|k| grid.blocks.span(axis, line(k), across));
            let Some(span) = spans.reduce(|a, b| [a[0].min(b[0]), a[1].max(b[1])]) else { break };
            let along = [line(at).min(line(end - 1)), line(at).max(line(end - 1)) + 1];
            let region = grid.region(axis, along, span);
            self.close_pixels -= (region[2] - region[0]).saturating_mul(region[3] - region[1]);
            if self.close_pixels < 0 {
                return Err(Unmeasured);
            }
            found = union(found, self.close_bounds(region)?);
            (at, width) = (end, (width * 2).min(grid.widest()));
        }
        Ok(found)
    }
}

/// The first look's blocks laid over the page's pixels at [`SCALE`].
struct Grid {
    blocks: Blocks,
    /// The page's size at [`SCALE`].
    size: [i64; 2],
    /// Pixels at [`SCALE`] to one of the first look's.
    per_px: f64,
}

impl Grid {
    /// The pixels at [`SCALE`] of the blocks `along` the axis and `across` it, and two of the first look's pixels around them.
    fn region(&self, axis: usize, along: [i64; 2], across: [i64; 2]) -> Px {
        let (x, y) = if axis == 0 { (along, across) } else { (across, along) };
        let from = |b: i64, max: i64| (((b * BLOCK - 2) as f64 * self.per_px).floor() as i64).clamp(0, max);
        let to = |b: i64, max: i64| (((b * BLOCK + 2) as f64 * self.per_px).ceil() as i64).clamp(0, max);
        [from(x[0], self.size[0]), from(y[0], self.size[1]), to(x[1], self.size[0]), to(y[1], self.size[1])]
    }

    /// Whether `found` already reaches as far out on this side as `line` does.
    fn reached(&self, found: Px, axis: usize, from_end: bool, line: i64) -> bool {
        let edge = |b: i64| (b * BLOCK) as f64 * self.per_px;
        let [x0, y0, x1, y1] = found.map(|v| v as f64);
        match (axis, from_end) {
            (0, false) => x0 <= edge(line),
            (0, true) => x1 >= edge(line + 1),
            (_, false) => y0 <= edge(line),
            (_, true) => y1 >= edge(line + 1),
        }
    }

    /// The blocks to look at across `axis`: all of them, or for the rows only those `found` takes in, as its left and
    /// right edges are known by then.
    fn across(&self, axis: usize, found: Option<Px>) -> [i64; 2] {
        match found {
            Some(f) if axis == 1 => {
                let block = |px: i64| px as f64 / self.per_px / BLOCK as f64;
                [(block(f[0]).floor() as i64).max(0), (block(f[2]).ceil() as i64).min(self.blocks.cols)]
            }
            _ => [0, if axis == 0 { self.blocks.rows } else { self.blocks.cols }],
        }
    }

    /// The most blocks across that still fit a tile at [`SCALE`].
    fn widest(&self) -> i64 {
        ((TILE as f64 / self.per_px) as i64 / BLOCK - 1).max(1)
    }
}

/// The bounds in view points (y down, from the page's top-left) of what shows on a `w` × `h` point page, on
/// pixels of exactly [`SCALE`] so a crop made from them measures the same again. Each edge is a pixel outside
/// the ink it found. `Err` when the page can't be measured whole.
fn view_bounds(m: &mut Measure, (w, h): (f32, f32)) -> Result<Option<[f32; 4]>, Unmeasured> {
    let size = [w, h].map(|pt| (f64::from(pt * SCALE).ceil() as i64).max(1));
    let pixels = f64::from(w) * f64::from(h) * f64::from(SCALE * SCALE);
    let found = if pixels <= MAX_PIXELS {
        m.close_bounds([0, 0, size[0], size[1]])?
    } else {
        let coarse = SCALE * (MAX_PIXELS / pixels).sqrt() as f32;
        if coarse < MIN_SCALE {
            return Err(Unmeasured);
        }
        m.large_bounds((w, h), size, coarse)?
    };
    Ok(found.map(|b| [b[0] - 1, b[1] - 1, b[2] + 1, b[3] + 1].map(|v| v as f32 / SCALE)))
}

/// The user-space bounds of what `page` shows that is not white, inside its crop box. `Ok(None)`
/// when the page is blank; `Err` when it can't be rendered, was only partly rendered, or `keep_going` (asked
/// between tiles) said to stop.
fn content_bounds_with(
    r: &mut PageRenderer,
    info: &PageInfo,
    page: usize,
    keep_going: &mut dyn FnMut() -> bool,
) -> Result<Option<[f64; 4]>, Unmeasured> {
    let (w, h) = (info.width, info.height);
    if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
        return Err(Unmeasured);
    }
    let mut m = Measure { r, page, tiles: 0, close_pixels: MAX_CLOSE_PIXELS, keep_going };
    let Some(v) = view_bounds(&mut m, (w, h))? else { return Ok(None) };
    let view = [v[0].max(0.0), v[1].max(0.0), v[2].min(w), v[3].min(h)];
    let (a, b) = (info.view_to_user(view[0], view[1]), info.view_to_user(view[2], view[3]));
    let rect = [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])].map(f64::from);
    // Set Page Boxes refuses a box under a point: such a page keeps its box.
    Ok((rect.iter().all(|v| v.is_finite()) && rect[2] - rect[0] >= 1.0 && rect[3] - rect[1] >= 1.0).then_some(rect))
}

/// What measuring a set of pages found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WhiteMarginCrops {
    /// The user-space bounds of each page that shows something. Blank pages are left out and keep their boxes.
    pub rects: Vec<(usize, [f64; 4])>,
    /// The pages (0-based) that could not be measured: too large, too detailed, or not drawn in full. They keep their boxes.
    pub unmeasured: Vec<usize>,
}

impl WhiteMarginCrops {
    /// The edit that sets `which` box of the measured pages.
    pub fn edit(&self, which: PageBox) -> Edit {
        Edit::RemoveWhiteMargins { which, rects: self.rects.clone() }
    }
}

impl Document {
    /// What the pages are measured on: what is displayed (comments without an appearance get the
    /// one drawn for display), in the document's true colours on white paper, with every comment
    /// whether or not View ▸ Hide all comments is on, and the layers as the file sets them.
    fn measuring_config(&self) -> RenderConfig {
        RenderConfig {
            layers: Arc::new(Vec::new()),
            reading_colors: ReadingColors::default(),
            transparent: false,
            hide_comments: false,
            ..self.config.clone()
        }
    }

    fn measuring_renderer(&self) -> PageRenderer {
        PageRenderer::new(self.display.clone(), self.measuring_config())
    }

    /// Whether [`crate::Edit::RemoveWhiteMargins`] of `which` may be applied to this document, with
    /// the refusal [`Session::apply`] gives. Asked before any page is measured, on every path
    /// (the dialog's job and the tool), so an edit that will be refused never starts measuring.
    pub fn check_white_margins_allowed(&self, which: PageBox) -> Result<(), EditError> {
        self.check_editable(&Edit::RemoveWhiteMargins { which, rects: Vec::new() })
    }

    /// The bounds of what each of `pages` shows that is not white, inside its crop box, for
    /// [`crate::Edit::RemoveWhiteMargins`]; the pages that could not be measured are listed apart.
    pub fn white_margin_crops(&self, pages: &[usize]) -> WhiteMarginCrops {
        let mut r = self.measuring_renderer();
        let mut out = WhiteMarginCrops::default();
        for &p in pages {
            let Some(info) = self.info.pages.get(p) else { continue };
            match content_bounds_with(&mut r, info, p, &mut || true) {
                Ok(bounds) => out.rects.extend(bounds.map(|b| (p, b))),
                Err(Unmeasured) => out.unmeasured.push(p),
            }
        }
        out
    }
}

/// Remove White Margins over a page range, detached from the session so a long range can be
/// measured on a worker thread.
pub struct WhiteMarginsJob {
    bytes: Arc<Vec<u8>>,
    config: RenderConfig,
    infos: Vec<PageInfo>,
    pub pages: Vec<usize>,
    pub which: PageBox,
}

impl WhiteMarginsJob {
    /// Measure the pages. `progress(done, total)` is called before each page and again before
    /// each further tile of one; returning `false` stops, and then there is nothing to apply.
    pub fn run(self, mut progress: impl FnMut(usize, usize) -> bool) -> Option<WhiteMarginCrops> {
        let mut r = PageRenderer::new(self.bytes, self.config);
        let total = self.pages.len();
        let mut out = WhiteMarginCrops::default();
        for (done, &page) in self.pages.iter().enumerate() {
            if !progress(done, total) {
                return None;
            }
            let Some(info) = self.infos.get(page) else { continue };
            let mut stopped = false;
            let bounds = content_bounds_with(&mut r, info, page, &mut || {
                stopped = !progress(done, total);
                !stopped
            });
            if stopped {
                return None;
            }
            match bounds {
                Ok(bounds) => out.rects.extend(bounds.map(|b| (page, b))),
                Err(Unmeasured) => out.unmeasured.push(page),
            }
        }
        Some(out)
    }
}

impl Session {
    /// A job measuring `pages` (0-based) of document `id` for Remove White Margins. Refused up
    /// front, before any page is measured, as [`Document::check_white_margins_allowed`] says.
    pub fn white_margins_job(&self, id: DocId, pages: &[usize], which: PageBox) -> Result<WhiteMarginsJob, EditError> {
        let doc = self.get(id).ok_or(EditError::NoDocument)?;
        doc.check_white_margins_allowed(which)?;
        let all = doc.info.pages.len();
        Ok(WhiteMarginsJob {
            bytes: doc.display.clone(),
            config: doc.measuring_config(),
            infos: doc.info.pages.clone(),
            pages: pages.iter().copied().filter(|p| *p < all).collect(),
            which,
        })
    }
}
