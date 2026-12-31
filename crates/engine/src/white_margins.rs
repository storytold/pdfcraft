//! Remove White Margins (Acrobat: Set Page Boxes ▸ Margin Controls, "Crops the page to the artwork
//! boundary"): the bounds of what a page shows that is not white.
//!
//! The page is rendered and its non-white pixels are measured, so everything that decides what is
//! visible counts as the renderer decides it: clipping, white fills (which stay margin), images,
//! and comments (a crop must not hide one). Layers are measured in the document's own default
//! state, not the view's: the crop is saved into the file, and others open it with those defaults.

use std::sync::Arc;

use pdfcraft_render::{PageInfo, PageRenderer, ReadingColors, RenderConfig, RenderRequest, RenderWarning, RenderedPage, Tile};

use crate::edit::check_permission;
use crate::{DocId, Document, Edit, EditError, PageBox, Session, guard};

/// Device pixels per point the page is measured at: half a point is finer than anyone sets a margin.
const SCALE: f32 = 2.0;
/// The most pixels a whole page is rendered at once; a larger page is first found at a lower
/// resolution, then each edge is measured again at [`SCALE`].
const MAX_PIXELS: f64 = 4_000_000.0;
/// The most pixels measured at [`SCALE`] on the edges of one page; a page needing more keeps its box.
const MAX_EDGE_PIXELS: i64 = 64_000_000;
/// The side of the largest tile the renderer draws.
const TILE: i64 = 4096;
/// A pixel this light in every channel is margin (anti-aliasing and near-white paper noise).
const WHITE: u8 = 250;
/// At a lower resolution a thin dark line is spread over a pixel and barely tints it, so only pure
/// white is margin there: the edges are measured again at [`SCALE`], where [`WHITE`] decides.
const COARSE_WHITE: u8 = 254;

/// A rectangle of device pixels, `[x0, y0, x1, y1)`.
type Px = [i64; 4];

/// A page that could not be measured whole: it keeps its box.
struct Unmeasured;

/// Render `page` at `scale` (a `tile` of it, or all) and check the result shows all of it.
fn render_whole(r: &mut PageRenderer, page: usize, scale: f32, tile: Option<Tile>) -> Result<RenderedPage, Unmeasured> {
    let shot = guard(|| r.render(RenderRequest { page, scale, tile, ..Default::default() })).map_err(|_| Unmeasured)?;
    // A render that skipped content for its limits shows less than the page holds: cropping to it
    // could hide what it left out, so the page keeps its box.
    if shot.error.is_some() || shot.width == 0 || shot.height == 0 || shot.warnings.contains(&RenderWarning::ContentTruncated) {
        return Err(Unmeasured);
    }
    Ok(shot)
}

/// The bounds of the pixels of `shot` darker than `white` in some channel, in the page's pixels
/// (the shot starts at `origin`).
fn ink_bounds(shot: &RenderedPage, white: u8, origin: [i64; 2]) -> Option<Px> {
    let width = shot.width as usize;
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    for (i, px) in shot.rgba.as_chunks::<4>().0.iter().enumerate() {
        if px[..3].iter().all(|c| *c >= white) {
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

/// The bounds of what shows in `region` of the page at [`SCALE`], drawn tile by tile.
fn region_bounds(r: &mut PageRenderer, page: usize, region: Px) -> Result<Option<Px>, Unmeasured> {
    let mut found: Option<Px> = None;
    for y in (region[1]..region[3]).step_by(TILE as usize) {
        for x in (region[0]..region[2]).step_by(TILE as usize) {
            let (w, h) = ((region[2] - x).min(TILE), (region[3] - y).min(TILE));
            let tile = Tile { x: u32::try_from(x).map_err(|_| Unmeasured)?, y: u32::try_from(y).map_err(|_| Unmeasured)?, w: w as u32, h: h as u32 };
            let shot = render_whole(r, page, SCALE, Some(tile))?;
            if let Some(b) = ink_bounds(&shot, WHITE, [x, y]) {
                found = Some(found.map_or(b, |f| [f[0].min(b[0]), f[1].min(b[1]), f[2].max(b[2]), f[3].max(b[3])]));
            }
        }
    }
    Ok(found)
}

/// The pixels at [`SCALE`] that take in the points `[x0, y0, x1, y1]` of a `w` × `h` point page.
fn region_of(pts: [f32; 4], page_px: [i64; 2]) -> Px {
    let at = |v: f32, max: i64, up: bool| {
        let px = f64::from(v * SCALE);
        (if up { px.ceil() } else { px.floor() } as i64).clamp(0, max)
    };
    [at(pts[0], page_px[0], false), at(pts[1], page_px[1], false), at(pts[2], page_px[0], true), at(pts[3], page_px[1], true)]
}

/// The bounds in view points (y down, from the page's top-left) of what shows on `page`, a
/// `w` × `h` point page, on pixels of exactly [`SCALE`] so a crop made from them measures the same
/// again. Each edge is a pixel outside the ink it found. `Err` when the page can't be measured whole.
fn view_bounds(r: &mut PageRenderer, page: usize, (w, h): (f32, f32)) -> Result<Option<[f32; 4]>, Unmeasured> {
    let page_px = [(f64::from(w * SCALE).ceil() as i64).max(1), (f64::from(h * SCALE).ceil() as i64).max(1)];
    let pixels = f64::from(w) * f64::from(h) * f64::from(SCALE * SCALE);
    if page_px[0] <= TILE && page_px[1] <= TILE && pixels <= MAX_PIXELS {
        let Some(b) = region_bounds(r, page, [0, 0, page_px[0], page_px[1]])? else { return Ok(None) };
        let s = SCALE;
        return Ok(Some([(b[0] - 1) as f32 / s, (b[1] - 1) as f32 / s, (b[2] + 1) as f32 / s, (b[3] + 1) as f32 / s]));
    }
    // A page too big to measure whole is found first at a lower resolution, then each of the four
    // edges is measured again, in a thin strip over where the first pass put it.
    let coarse = if pixels > MAX_PIXELS { SCALE * (MAX_PIXELS / pixels).sqrt() as f32 } else { SCALE };
    let shot = render_whole(r, page, coarse, None)?;
    let white = if coarse < SCALE { COARSE_WHITE } else { WHITE };
    let Some(b) = ink_bounds(&shot, white, [0, 0]) else { return Ok(None) };
    let (sx, sy) = (w / shot.width as f32, h / shot.height as f32);
    let c = [b[0] as f32 * sx, b[1] as f32 * sy, b[2] as f32 * sx, b[3] as f32 * sy];
    // The ink of the first pass lies within a pixel of this box; the strips reach two further.
    let (x0, y0, x1, y1) = ((c[0] - 2.0 * sx).max(0.0), (c[1] - 2.0 * sy).max(0.0), (c[2] + 2.0 * sx).min(w), (c[3] + 2.0 * sy).min(h));
    let strips = [[x0, y0, c[0] + 3.0 * sx, y1], [x0, y0, x1, c[1] + 3.0 * sy], [c[2] - 3.0 * sx, y0, x1, y1], [x0, c[3] - 3.0 * sy, x1, y1]];
    let strips = strips.map(|s| region_of(s, page_px));
    let area: i64 = strips.iter().map(|s| (s[2] - s[0]).saturating_mul(s[3] - s[1])).fold(0, i64::saturating_add);
    if area > MAX_EDGE_PIXELS {
        return Err(Unmeasured);
    }
    // An edge with nothing measurable at SCALE (ink too faint for WHITE) stays where the first pass put it.
    let mut edge = |strip: Px, k: usize, fallback: f32, pad: f32| -> Result<f32, Unmeasured> {
        Ok(region_bounds(r, page, strip)?.map_or(fallback, |f| (f[k] as f32 + pad) / SCALE))
    };
    let left = edge(strips[0], 0, c[0] - sx, -1.0)?;
    let top = edge(strips[1], 1, c[1] - sy, -1.0)?;
    let right = edge(strips[2], 2, c[2] + sx, 1.0)?;
    let bottom = edge(strips[3], 3, c[3] + sy, 1.0)?;
    Ok(Some([left, top, right, bottom]))
}

/// The user-space bounds of what `page` shows that is not white, inside its crop box. `None`
/// when the page is blank, can't be rendered, or was only partly rendered.
fn content_bounds_with(r: &mut PageRenderer, info: &PageInfo, page: usize) -> Option<[f64; 4]> {
    let (w, h) = (info.width, info.height);
    if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
        return None;
    }
    let v = view_bounds(r, page, (w, h)).ok()??;
    let view = [v[0].max(0.0), v[1].max(0.0), v[2].min(w), v[3].min(h)];
    let (a, b) = (info.view_to_user(view[0], view[1]), info.view_to_user(view[2], view[3]));
    let rect = [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])].map(f64::from);
    // Set Page Boxes refuses a box under a point: such a page keeps its box.
    (rect.iter().all(|v| v.is_finite()) && rect[2] - rect[0] >= 1.0 && rect[3] - rect[1] >= 1.0).then_some(rect)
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

    /// The user-space bounds of what `page` (0-based) shows that is not white, inside its crop
    /// box. `None` when the page is blank or can't be rendered.
    pub fn content_bounds(&self, page: usize) -> Option<[f64; 4]> {
        let info = self.info.pages.get(page)?;
        content_bounds_with(&mut self.measuring_renderer(), info, page)
    }

    /// [`Self::content_bounds`] of each of `pages` that shows something, for
    /// [`crate::Edit::RemoveWhiteMargins`]. Blank pages are left out, so they keep their boxes.
    pub fn white_margin_crops(&self, pages: &[usize]) -> Vec<(usize, [f64; 4])> {
        let mut r = self.measuring_renderer();
        pages.iter().filter_map(|&p| content_bounds_with(&mut r, self.info.pages.get(p)?, p).map(|b| (p, b))).collect()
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
    /// Measure the pages. `progress(done, total)` is called before each page; returning `false`
    /// stops, and then there is no edit to apply.
    pub fn run(self, mut progress: impl FnMut(usize, usize) -> bool) -> Option<Edit> {
        let mut r = PageRenderer::new(self.bytes, self.config);
        let total = self.pages.len();
        let mut rects = Vec::new();
        for (done, &page) in self.pages.iter().enumerate() {
            if !progress(done, total) {
                return None;
            }
            if let Some(info) = self.infos.get(page)
                && let Some(b) = content_bounds_with(&mut r, info, page)
            {
                rects.push((page, b));
            }
        }
        Some(Edit::RemoveWhiteMargins { which: self.which, rects })
    }
}

impl Session {
    /// A job measuring `pages` (0-based) of document `id` for Remove White Margins. Refused up
    /// front, before any page is measured, when the document can't be edited or forbids page changes.
    pub fn white_margins_job(&self, id: DocId, pages: &[usize], which: PageBox) -> Result<WhiteMarginsJob, EditError> {
        let doc = self.get(id).ok_or(EditError::NoDocument)?;
        let editor = doc.editor.as_ref().ok_or_else(|| EditError::ReadOnly(doc.read_only_reason.clone().unwrap_or_default()))?;
        if let Some(p) = editor.cos.permissions() {
            check_permission(&Edit::RemoveWhiteMargins { which, rects: Vec::new() }, &p)?;
        }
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
