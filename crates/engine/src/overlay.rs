//! Compare ▸ Overlay: two revisions of a page drawn as one, each in a colour of its own (the old
//! red, the new teal by default). Each page's ink is how dark it is, whatever its colour. Ink
//! both revisions draw is grey, as dark as the lighter of the two, so what they share comes out
//! black and only what changed keeps a colour: each revision's ink past the shared tints white
//! towards its colour. This reads drawings, whose text is
//! stored in no useful order, where comparing text cannot.
//!
//! Points here are display points: a page as it shows, after `/Rotate` and `/UserUnit`, from its
//! top-left corner, y down (the text layer's view space). The old page is placed on the new one
//! by [`Placement`]: corner on corner unless a placement moves or scales it.

use std::sync::Arc;

use pdfcraft_render::{PageRenderer, RenderConfig, RenderRequest, RenderWarning, RequestKind, Tile, device_pixels};

use crate::{DocId, EditError, Session};

/// Most pixels one overlay render holds (each of its two page renders holds as many).
const MAX_PIXELS: u64 = 32 << 20;
/// Longest side of an overlay render, in pixels.
const MAX_SIDE: u32 = 16_384;
/// Longest side of one page render: the renderer draws a tile of at most this many pixels a
/// side, so a page region is drawn in tiles of this size.
const RENDER_TILE: u32 = 4096;
/// Pixels a display point at least, at which lines are told apart from fills when lines count
/// as solid: drawn smaller, a faint line covers part of a pixel and falls under the faintest a
/// line can be, while a darker one doesn't, so a zoomed-out view would colour lines a closer one
/// shows black.
const LINE_SCALE: f32 = 2.0;
/// Most times finer than the view the ink is drawn for that.
const MAX_SUPERSAMPLE: u32 = 8;
/// Most pixels the finer ink of one revision holds.
const MAX_SUPERSAMPLE_PIXELS: u64 = 24 << 20;
/// The scales, in pixels a point, the renderer draws at; past them it draws at the nearest.
const RENDER_SCALES: std::ops::RangeInclusive<f32> = 0.01..=400.0;
/// The dpi a whole-page overlay is drawn at.
const DPI: std::ops::RangeInclusive<f32> = 18.0..=600.0;

/// The revisions' colours and how strongly each shows (0 hides it, 1 is full strength).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayStyle {
    pub old: [u8; 3],
    pub new: [u8; 3],
    pub old_opacity: f32,
    pub new_opacity: f32,
    /// Count any visible line as full ink, however faint ([`solidify`]): a detail drawn pale grey
    /// in one revision and black in the other is the same detail, and shows black. Filled areas
    /// keep their own shade, so a light fill doesn't become a block. Off, ink is as dark as it is
    /// drawn, so a change of shade shows in a revision's colour.
    pub solid_lines: bool,
}

impl Default for OverlayStyle {
    /// Red and teal, each at least 3:1 against white (4.0:1 and 4.8:1).
    fn default() -> Self {
        Self { old: [255, 0, 0], new: [0, 128, 128], old_opacity: 1.0, new_opacity: 1.0, solid_lines: true }
    }
}

/// Where the old page lies on the new one: a point `p` of the old page (display points) lands on
/// `scale × p + offset` of the new. Sheets are aligned by moving and scaling, never turned.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub scale: f64,
    pub offset: [f64; 2],
}

impl Default for Placement {
    /// Corner on corner, at the same size.
    fn default() -> Self {
        Self { scale: 1.0, offset: [0.0, 0.0] }
    }
}

impl Placement {
    /// Whether every number is finite and the scale positive.
    fn usable(&self) -> bool {
        self.scale.is_finite() && self.scale > 0.0 && self.offset.iter().all(|o| o.is_finite())
    }

    /// The scale the old page is drawn at when the new one is at `scale`, in pixels a point.
    fn old_scale(&self, scale: f32) -> f32 {
        (f64::from(scale) * self.scale) as f32
    }

    /// Whether the old page can be drawn when the new one is at `scale`.
    fn draws_at(&self, scale: f32) -> bool {
        self.usable() && RENDER_SCALES.contains(&self.old_scale(scale))
    }

    /// The placement that brings points `old[0]` and `old[1]` of the old page onto `new[0]` and
    /// `new[1]` of the new one (display points), as nearly as moving and scaling can: the scale
    /// is the ratio of their distances and their midpoints meet. `None` when either pair is
    /// closer than a point apart, a point isn't finite, or the scale is beyond 1:20.
    pub fn from_points(old: [[f64; 2]; 2], new: [[f64; 2]; 2]) -> Option<Self> {
        let span = |p: [[f64; 2]; 2]| (p[1][0] - p[0][0]).hypot(p[1][1] - p[0][1]);
        let (from, to) = (span(old), span(new));
        if !(from.is_finite() && to.is_finite()) || from < 1.0 || to < 1.0 {
            return None;
        }
        let scale = to / from;
        if !(0.05..=20.0).contains(&scale) {
            return None;
        }
        let mid = |p: [[f64; 2]; 2]| [(p[0][0] + p[1][0]) / 2.0, (p[0][1] + p[1][1]) / 2.0];
        let (m, n) = (mid(old), mid(new));
        let offset = [n[0] - scale * m[0], n[1] - scale * m[1]];
        offset.iter().all(|v| v.is_finite()).then_some(Self { scale, offset })
    }

    /// How far the two pairs turn against each other, in degrees: a placement only moves and
    /// scales, so a turn of more than a fraction of a degree leaves the far ends apart.
    pub fn turn_between(old: [[f64; 2]; 2], new: [[f64; 2]; 2]) -> f64 {
        let angle = |p: [[f64; 2]; 2]| (p[1][1] - p[0][1]).atan2(p[1][0] - p[0][0]);
        let d = (angle(new) - angle(old)).to_degrees();
        // Within -180..180.
        (d + 540.0).rem_euclid(360.0) - 180.0
    }
}

/// What an overlay render shows: page `old_page` of the old document placed on page `new_page`
/// of the new by `placement`, drawn in `style`: the `size` pixels from device pixel `origin` of
/// the new page at `scale` pixels a display point. The origin may lie left of or above the page,
/// where an old sheet placed further out still shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayRequest {
    pub old_page: usize,
    pub new_page: usize,
    pub scale: f32,
    pub origin: [f64; 2],
    pub size: [u32; 2],
    pub placement: Placement,
    pub style: OverlayStyle,
}

/// An overlay render: straight (not premultiplied) RGBA, opaque, row-major.
#[derive(Clone, Debug, PartialEq)]
pub struct OverlayImage {
    pub request: OverlayRequest,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// Why a page, or the whole render, couldn't be drawn; what could be is still drawn.
    pub errors: Vec<String>,
    /// What the renderer met drawing either revision's page without failing, once each.
    pub warnings: Vec<OverlayWarning>,
}

/// A non-fatal condition met drawing one revision's page, such as content left out at a
/// renderer limit, which would read as a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlayWarning {
    /// Whether it was the old revision's page.
    pub old: bool,
    /// The page (0-based).
    pub page: usize,
    pub warning: RenderWarning,
}

/// A whole-page overlay: page `old_page` of the old document on page `new_page` of the new, at
/// `dpi` (18 to 600).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageOverlay {
    pub old_page: usize,
    pub new_page: usize,
    pub dpi: f32,
    pub placement: Placement,
    pub style: OverlayStyle,
}

/// Renders overlays of two documents: each parsed once, for as many renders as the view asks.
/// Not tied to the session, so it can work on another thread.
pub struct OverlayRenderer {
    old: PageRenderer,
    new: PageRenderer,
    /// Each document's pages' display sizes, in points.
    old_sizes: Vec<[f32; 2]>,
    new_sizes: Vec<[f32; 2]>,
}

impl Session {
    /// An overlay renderer for `old` against `new`, each drawn as Save would write it (edits
    /// included; appearances drawn only for display are not).
    pub fn overlay_renderer(&self, old: DocId, new: DocId) -> Result<OverlayRenderer, EditError> {
        let renderer = |id: DocId| {
            let d = self.get(id).ok_or(EditError::NoDocument)?;
            let config = RenderConfig { password: d.password.as_deref().map(Arc::from), ..Default::default() };
            let sizes = d.info.pages.iter().map(|p| [p.width, p.height]).collect();
            Ok::<_, EditError>((PageRenderer::new(d.bytes.clone(), config), sizes))
        };
        let ((old, old_sizes), (new, new_sizes)) = (renderer(old)?, renderer(new)?);
        Ok(OverlayRenderer { old, new, old_sizes, new_sizes })
    }

    /// The whole of page `page.new_page` of `new` with page `page.old_page` of `old` overlaid,
    /// and as much around it as the placed old page reaches, so what only the old page draws
    /// past the new one's edges still shows. The new page's top-left corner is at pixel
    /// `-request.origin` of the image.
    pub fn overlay_page(&self, old: DocId, new: DocId, page: PageOverlay) -> Result<OverlayImage, EditError> {
        let PageOverlay { old_page, new_page, dpi, placement, style } = page;
        let mut r = self.overlay_renderer(old, new)?;
        let new_size = r.new_size(new_page).ok_or_else(|| EditError::Invalid(format!("the new file has no page {}", new_page.saturating_add(1))))?;
        let old_size = r.old_size(old_page).ok_or_else(|| EditError::Invalid(format!("the old file has no page {}", old_page.saturating_add(1))))?;
        let dpi = dpi.clamp(*DPI.start(), *DPI.end());
        let scale = dpi / 72.0;
        let drawn = placement.draws_at(scale).then_some(old_size);
        let Extent { origin, size } = Extent::of(new_size, drawn, placement, scale);
        if !fits(size) {
            let [w, h] = size;
            let most = MAX_PIXELS / 1_000_000;
            let hint = match largest_dpi(new_size, old_size, placement) {
                Some(d) => format!("use {d} dpi or lower"),
                None => "the placed pages are too large or too far apart".into(),
            };
            return Err(EditError::Invalid(format!(
                "the overlay is {w} × {h} pixels at {dpi} dpi, more than {MAX_SIDE} on a side or {most} million in all: {hint}"
            )));
        }
        let [w, h] = size.map(|v| v as u32);
        let image = r.render(OverlayRequest { old_page, new_page, scale, origin, size: [w, h], placement, style });
        if image.rgba.is_empty() {
            return Err(EditError::Invalid(image.errors.join("; ")));
        }
        Ok(image)
    }
}

/// What the new page and the placed old one cover together at some scale: from device pixel
/// `origin` of the new page, `size` whole pixels (as numbers, since a far placement can be past
/// any image's size).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Extent {
    origin: [f64; 2],
    size: [f64; 2],
}

impl Extent {
    /// Of pages of these display sizes, in points, at `scale`; no `old` when it isn't drawn.
    fn of(new: [f32; 2], old: Option<[f32; 2]>, placement: Placement, scale: f32) -> Self {
        let old = old.filter(|_| placement.usable());
        let px = |points: f64| points * f64::from(scale);
        let mut extent = Self { origin: [0.0; 2], size: [0.0; 2] };
        for i in 0..2 {
            let (mut lo, mut hi) = (0.0, px(f64::from(new[i])));
            if let Some(old) = old {
                let at = px(placement.offset[i]);
                // Drawing takes the placement to a whole pixel, up to half of one either way.
                let (at, slack) = if (at - at.round()).abs() < 0.01 { (at.round(), 0.0) } else { (at, 0.5) };
                (lo, hi) = ((at - slack).min(lo), (at + px(placement.scale * f64::from(old[i])) + slack).max(hi));
            }
            // Out to whole pixels, float noise aside, as `device_pixels` does.
            extent.origin[i] = (lo + 0.01).floor();
            extent.size[i] = (hi - extent.origin[i] - 0.01).ceil().max(1.0);
        }
        extent
    }
}

/// Whether one overlay render can hold `w` × `h` pixels.
fn fits([w, h]: [f64; 2]) -> bool {
    w <= f64::from(MAX_SIDE) && h <= f64::from(MAX_SIDE) && w * h <= MAX_PIXELS as f64
}

/// The largest whole dpi at which both placed pages fit one render; `None` when none does.
fn largest_dpi(new: [f32; 2], old: [f32; 2], placement: Placement) -> Option<u32> {
    let (mut lo, mut hi) = (*DPI.start() as u32, *DPI.end() as u32);
    let fits_at = |dpi: u32| fits(Extent::of(new, Some(old), placement, dpi as f32 / 72.0).size);
    if !fits_at(lo) {
        return None;
    }
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if fits_at(mid) { lo = mid } else { hi = mid - 1 }
    }
    Some(lo)
}

impl OverlayRenderer {
    /// Page `page` of the new document's display size, in points.
    pub fn new_size(&self, page: usize) -> Option<[f32; 2]> {
        self.new_sizes.get(page).copied()
    }

    /// Page `page` of the old document's display size, in points.
    pub fn old_size(&self, page: usize) -> Option<[f32; 2]> {
        self.old_sizes.get(page).copied()
    }

    /// Draw `req`. Never panics: a revision that can't be drawn is left out and said in `errors`;
    /// when neither can, there is no image, rather than a blank one that reads as no change.
    pub fn render(&mut self, req: OverlayRequest) -> OverlayImage {
        let mut errors = Vec::new();
        let mut warnings = Vec::new();
        let [w, h] = req.size;
        let [x, y] = req.origin;
        let empty = |errors: Vec<String>| OverlayImage { request: req, width: 0, height: 0, rgba: Vec::new(), errors, warnings: Vec::new() };
        if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE || u64::from(w) * u64::from(h) > MAX_PIXELS || !(x.is_finite() && y.is_finite()) {
            return empty(vec!["the overlay is empty or too large to draw".into()]);
        }
        if !RENDER_SCALES.contains(&req.scale) {
            return empty(vec![format!("the scale, {} pixels a point, is outside 0.01 to 400", req.scale)]);
        }
        // Lines counting as solid are found in ink drawn at LINE_SCALE at least, then shrunk. How
        // much finer is set by all the placed pages cover at this scale, so a region is drawn as
        // finely as the whole; one larger than that is kept within the budget too.
        let k = if req.style.solid_lines {
            let region = supersample(req.scale, [w, h].map(f64::from));
            let old = self.old_size(req.old_page).filter(|_| req.placement.draws_at(req.scale));
            let all = self.new_size(req.new_page).map_or(region, |new| supersample(req.scale, Extent::of(new, old, req.placement, req.scale).size));
            // No finer than the old page, which may be placed larger, can be drawn.
            let most = old.map_or(MAX_SUPERSAMPLE, |_| (RENDER_SCALES.end() / req.placement.old_scale(req.scale)) as u32);
            region.min(all).min(most.max(1))
        } else {
            1
        };
        let (sw, sh, scale) = (w * k, h * k, req.scale * k as f32);
        // Lines are what is narrower than a point and a half on the page.
        let reach = ((1.5 * scale).ceil() as usize).clamp(1, MAX_LINE_REACH);
        // Finding lines looks `2 × reach` pixels around each one, so the ink is drawn with that
        // margin around the region and cut back after: a region then matches the same pixels of
        // the whole page.
        let margin = if req.style.solid_lines { 2 * reach as u32 } else { 0 };
        let (mw, mh) = (sw + 2 * margin, sh + 2 * margin);
        let (x, y) = (x.round() * f64::from(k) - f64::from(margin), y.round() * f64::from(k) - f64::from(margin));
        let mut out = Out { errors: &mut errors, warnings: &mut warnings };
        let new_ink = match self.new_size(req.new_page) {
            Some(size) => ink_of(&mut self.new, req.new_page, size, scale, Region { x, y, w: mw, h: mh }, false, &mut out),
            None => {
                out.errors.push(format!("the new file has no page {}", req.new_page.saturating_add(1)));
                None
            }
        };
        // The old page at the scale that puts its points where the placement says: device pixel
        // (x, y) of the new page is old display point ((x / scale) - offset) / placement scale.
        let old_ink = match self.old_size(req.old_page) {
            Some(_) if !req.placement.usable() => {
                out.errors.push(UNPLACED.into());
                None
            }
            Some(_) if !req.placement.draws_at(req.scale) => {
                out.errors.push(format!(
                    "the old file's placement draws it at {:.3} pixels a point, outside the 0.01 to 400 that can be drawn, so it isn't drawn",
                    req.placement.old_scale(req.scale)
                ));
                None
            }
            Some(size) => {
                // The placement goes to whole pixels by itself, whatever region is drawn, and to
                // the nearest: a hair short of one, rounding down would shift a whole pixel.
                let [ox, oy] = req.placement.offset.map(|o| (o * f64::from(scale)).round());
                let region = Region { x: x - ox, y: y - oy, w: mw, h: mh };
                if region.x.is_finite() && region.y.is_finite() {
                    ink_of(&mut self.old, req.old_page, size, req.placement.old_scale(scale), region, true, &mut out)
                } else {
                    out.errors.push(UNPLACED.into());
                    None
                }
            }
            None => {
                out.errors.push(format!("the old file has no page {}", req.old_page.saturating_add(1)));
                None
            }
        };
        // Each revision that couldn't be drawn has said so once.
        if errors.len() > 1 {
            return empty(errors);
        }
        let (mut old_ink, mut new_ink) = (old_ink, new_ink);
        for ink in [old_ink.as_mut(), new_ink.as_mut()].into_iter().flatten() {
            if req.style.solid_lines {
                solidify(ink, mw as usize, mh as usize, reach);
                *ink = crop(ink, mw as usize, margin as usize, sw as usize, sh as usize);
                if k > 1 {
                    *ink = shrink(ink, w as usize, h as usize, k as usize);
                }
            }
        }
        let rgba = blend(old_ink.as_deref(), new_ink.as_deref(), w as usize * h as usize, &req.style);
        OverlayImage { request: req, width: w, height: h, rgba, errors, warnings }
    }
}

/// Why the old revision is left out when its placement can't be used.
const UNPLACED: &str = "the old file's placement is not finite and positive, so it isn't drawn";

/// Where a render says what went wrong or was left out.
struct Out<'a> {
    errors: &'a mut Vec<String>,
    warnings: &'a mut Vec<OverlayWarning>,
}

/// The `w` × `h` pixels `margin` in from the top-left of `ink`, which is `stride` wide.
fn crop(ink: &[u8], stride: usize, margin: usize, w: usize, h: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(w * h);
    for row in 0..h {
        let start = (row + margin) * stride + margin;
        match ink.get(start..start + w) {
            Some(line) => out.extend_from_slice(line),
            None => out.resize(out.len() + w, 0),
        }
    }
    out
}

/// `w` × `h` device pixels from the whole device pixel (`x`, `y`) of a page drawn at some scale.
#[derive(Clone, Copy)]
struct Region {
    x: f64,
    y: f64,
    w: u32,
    h: u32,
}

/// The ink (0 white … 255 black) of `region` of `page` (of the old revision when `old`) drawn
/// at `scale`, in tiles the renderer can draw; where the region runs past the page, no ink.
/// `None` when nothing of the page is in it or it couldn't be drawn (said in `out`).
fn ink_of(r: &mut PageRenderer, page: usize, size: [f32; 2], scale: f32, region: Region, old: bool, out: &mut Out) -> Option<Vec<u8>> {
    let Region { x, y, w, h } = region;
    let (pw, ph) = (f64::from(device_pixels(size[0], scale)), f64::from(device_pixels(size[1], scale)));
    // The part of the region on the page, in page pixels.
    let (x0, y0) = (x.max(0.0), y.max(0.0));
    let (x1, y1) = ((x + f64::from(w)).min(pw), (y + f64::from(h)).min(ph));
    if !(x0 < x1 && y0 < y1) {
        return None;
    }
    let (on_w, on_h) = ((x1 - x0) as u32, (y1 - y0) as u32);
    let mut ink = vec![0u8; w as usize * h as usize];
    // Where the drawn part starts in the region.
    let (dx, dy) = ((x0 - x) as usize, (y0 - y) as usize);
    for ty in (0..on_h).step_by(RENDER_TILE as usize) {
        for tx in (0..on_w).step_by(RENDER_TILE as usize) {
            let tile = Tile { x: x0 as u32 + tx, y: y0 as u32 + ty, w: RENDER_TILE.min(on_w - tx), h: RENDER_TILE.min(on_h - ty) };
            let drawn = r.render(RenderRequest { page, kind: RequestKind::Pixels, tile: Some(tile), scale, tag: 0, preview: false });
            if let Some(e) = drawn.error {
                let file = if old { "old" } else { "new" };
                out.errors.push(format!("the {file} file's page {}: {e}", page.saturating_add(1)));
                return None;
            }
            for &warning in &drawn.warnings {
                let seen = OverlayWarning { old, page, warning };
                if !out.warnings.contains(&seen) {
                    out.warnings.push(seen);
                }
            }
            let (tw, th) = (drawn.width as usize, drawn.height as usize);
            let (left, top) = (dx + tx as usize, dy + ty as usize);
            for row in 0..th {
                let Some(src) = drawn.rgba.get(row * tw * 4..(row + 1) * tw * 4) else { break };
                if top + row >= h as usize || left >= w as usize {
                    break;
                }
                let start = (top + row) * w as usize + left;
                let Some(dst) = ink.get_mut(start..start + tw.min(w as usize - left)) else { break };
                for (d, px) in dst.iter_mut().zip(src.as_chunks::<4>().0) {
                    *d = ink_of_pixel(*px);
                }
            }
        }
    }
    Some(ink)
}

/// How dark a premultiplied pixel is over white: 0 for white or nothing, 255 for black.
fn ink_of_pixel([r, g, b, a]: [u8; 4]) -> u8 {
    // Over white: what isn't covered shows the paper.
    let paper = 255 - u32::from(a);
    let [r, g, b] = [r, g, b].map(|c| (u32::from(c) + paper).min(255));
    // Rec. 709 luma, in 1/1024ths.
    let luma = (218 * r + 732 * g + 74 * b) >> 10;
    255 - luma.min(255) as u8
}

/// How many times finer than `scale` to draw the ink of `w` × `h` pixels, so lines are found at
/// [`LINE_SCALE`] at least, within [`MAX_SUPERSAMPLE`] and [`MAX_SUPERSAMPLE_PIXELS`].
fn supersample(scale: f32, [w, h]: [f64; 2]) -> u32 {
    let wanted = (LINE_SCALE / scale).ceil();
    let mut k = if wanted.is_finite() && wanted > 1.0 { (wanted as u32).min(MAX_SUPERSAMPLE) } else { 1 };
    while k > 1 && w * h * f64::from(k * k) > MAX_SUPERSAMPLE_PIXELS as f64 {
        k -= 1;
    }
    k
}

/// `ink` of `w × k` by `h × k` pixels shrunk to `w` × `h`, each pixel the mean of its `k` × `k`.
fn shrink(ink: &[u8], w: usize, h: usize, k: usize) -> Vec<u8> {
    let sw = w * k;
    let mut out = vec![0u8; w * h];
    for (y, row) in out.chunks_mut(w.max(1)).enumerate() {
        for (x, v) in row.iter_mut().enumerate() {
            let mut sum = 0u32;
            for dy in 0..k {
                let start = (y * k + dy) * sw + x * k;
                sum += ink.get(start..start + k).map_or(0, |s| s.iter().map(|&p| u32::from(p)).sum());
            }
            *v = (sum / (k * k) as u32) as u8;
        }
    }
    out
}

/// A line's ink above what is around it, from which it starts to count as solid (about 1% of
/// black: below it is noise in scans and pictures).
const LINE_FAINT: f32 = 3.0;
/// A line's ink above what is around it from which it counts as full (4% of black: the palest
/// linework drawings use, light grey on white, spread over two pixels by anti-aliasing).
const LINE_SOLID: f32 = 10.0;
/// Widest reach, in pixels, of what counts as a line.
const MAX_LINE_REACH: usize = 12;

/// Make the lines of `ink` (`w` × `h`) full ink, however faint, and leave filled areas as they
/// are. A line is ink in a mark narrower than `2 × reach + 1` pixels: the morphological opening
/// (the smallest ink over each square of that size, then the largest over it again) keeps the
/// filled areas and drops the lines, so what the opening drops is the lines' own ink above
/// their background. That ink counts as solid from [`LINE_FAINT`] to [`LINE_SOLID`], in
/// proportion between, so anti-aliased edges stay smooth.
fn solidify(ink: &mut [u8], w: usize, h: usize, reach: usize) {
    if w == 0 || h == 0 || ink.len() != w * h {
        return;
    }
    let mut opened = ink.to_vec();
    let mut scratch = vec![0u8; w * h];
    // Erode (the smallest), then dilate (the largest), each across rows and then down columns.
    for erode in [true, false] {
        sweep(&opened, &mut scratch, w, h, reach, erode, true);
        sweep(&scratch, &mut opened, w, h, reach, erode, false);
    }
    for (k, &o) in ink.iter_mut().zip(&opened) {
        let line = f32::from(k.saturating_sub(o));
        let solid = ((line - LINE_FAINT) / (LINE_SOLID - LINE_FAINT)).clamp(0.0, 1.0) * 255.0;
        *k = (solid as u8).max(o);
    }
}

/// The smallest (`erode`) or largest value of `src` within `reach` of each pixel, along rows
/// (`rows`) or columns, into `dst`. Past the edges counts as no ink for the largest and as full
/// ink for the smallest, so marks at an edge keep their shape.
fn sweep(src: &[u8], dst: &mut [u8], w: usize, h: usize, reach: usize, erode: bool, rows: bool) {
    let (lines, len, step) = if rows { (h, w, 1) } else { (w, h, w) };
    let pick = |a: u8, b: u8| if erode { a.min(b) } else { a.max(b) };
    let pad = if erode { 255 } else { 0 };
    let k = 2 * reach + 1;
    // Van Herk / Gil–Werman: a running extreme from each block's start and from its end, so each
    // window takes two lookups whatever its size.
    let mut fwd = vec![pad; len + 2 * reach];
    let mut bwd = vec![pad; len + 2 * reach];
    let mut padded = vec![pad; len + 2 * reach];
    for line in 0..lines {
        let start = if rows { line * w } else { line };
        for (i, v) in padded.iter_mut().skip(reach).take(len).enumerate() {
            *v = src.get(start + i * step).copied().unwrap_or(pad);
        }
        let n = padded.len();
        for i in 0..n {
            fwd[i] = if i % k == 0 { padded[i] } else { pick(fwd[i - 1], padded[i]) };
        }
        for i in (0..n).rev() {
            bwd[i] = if i == n - 1 || (i + 1) % k == 0 { padded[i] } else { pick(bwd[i + 1], padded[i]) };
        }
        for i in 0..len {
            // The window [i, i + 2 reach] of the padded line is centred on pixel i.
            let v = pick(bwd[i], fwd[(i + 2 * reach).min(n - 1)]);
            if let Some(d) = dst.get_mut(start + i * step) {
                *d = v;
            }
        }
    }
}

/// The overlay of two inks (`None`: no ink) of `pixels` pixels, as straight opaque RGBA: white
/// darkened by the ink both draw, and tinted towards each revision's colour by its ink past that.
fn blend(old: Option<&[u8]>, new: Option<&[u8]>, pixels: usize, style: &OverlayStyle) -> Vec<u8> {
    // A tint per ink level and channel: 255 - ink × (255 - colour) / 255, in 0..255.
    let table = |colour: [u8; 3]| {
        let mut t = [[255u8; 3]; 256];
        for (ink, row) in t.iter_mut().enumerate() {
            for (c, v) in row.iter_mut().enumerate() {
                let fade = ink as f32 / 255.0 * (255.0 - f32::from(colour[c]));
                *v = (255.0 - fade).round().clamp(0.0, 255.0) as u8;
            }
        }
        t
    };
    let strength = |o: f32| if o.is_finite() { o.clamp(0.0, 1.0) } else { 0.0 };
    let (oo, on) = (strength(style.old_opacity), strength(style.new_opacity));
    let (to, tn) = (table(style.old), table(style.new));
    let level = |ink: Option<&u8>, o: f32| ink.map_or(0, |&k| (f32::from(k) * o).round() as u8);
    let mut out = vec![255u8; pixels * 4];
    for (i, px) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (ka, kb) = (level(old.and_then(|o| o.get(i)), oo), level(new.and_then(|n| n.get(i)), on));
        // Ink both draw is grey, as dark as the lighter of the two; each revision's ink past it
        // tints in its colour.
        let both = ka.min(kb);
        let (a, b) = (to[usize::from(ka - both)], tn[usize::from(kb - both)]);
        let grey = u32::from(255 - both);
        for c in 0..3 {
            px[c] = ((grey * u32::from(a[c]) * u32::from(b[c]) + 255 * 255 / 2) / (255 * 255)) as u8;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(rgba: &[u8], w: u32, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * w + x) * 4) as usize;
        [rgba[i], rgba[i + 1], rgba[i + 2]]
    }

    #[test]
    fn shared_ink_is_black_and_each_revisions_own_keeps_its_colour() {
        let style = OverlayStyle::default();
        // White, old only, new only, both.
        let old = [0, 255, 0, 255];
        let new = [0, 0, 255, 255];
        let out = blend(Some(&old), Some(&new), 4, &style);
        assert_eq!(px(&out, 4, 0, 0), [255, 255, 255], "paper stays white");
        assert_eq!(px(&out, 4, 1, 0), [255, 0, 0], "the old revision's own ink is red");
        assert_eq!(px(&out, 4, 2, 0), [0, 128, 128], "the new revision's own ink is teal");
        assert_eq!(px(&out, 4, 3, 0), [0, 0, 0], "ink both share is black");
        assert!(out.as_chunks::<4>().0.iter().all(|p| p[3] == 255), "opaque");
    }

    #[test]
    fn a_hidden_revision_leaves_no_trace_and_a_faded_one_is_lighter() {
        let hidden = OverlayStyle { old_opacity: 0.0, ..Default::default() };
        let out = blend(Some(&[255]), None, 1, &hidden);
        assert_eq!(px(&out, 1, 0, 0), [255, 255, 255]);
        let faded = OverlayStyle { new_opacity: 0.5, solid_lines: false, ..Default::default() };
        let out = blend(None, Some(&[255]), 1, &faded);
        assert_eq!(px(&out, 1, 0, 0), [127, 191, 191], "half-strength teal");
    }

    /// A 40 × 40 sheet: a one-pixel line of `line` ink down column 5, and a 20 × 20 fill of
    /// `fill` ink from (15, 10).
    fn sheet(line: u8, fill: u8) -> Vec<u8> {
        let mut ink = vec![0u8; 40 * 40];
        for y in 0..40 {
            ink[y * 40 + 5] = line;
        }
        for y in 10..30 {
            for x in 15..35 {
                ink[y * 40 + x] = fill;
            }
        }
        ink
    }

    #[test]
    fn zoomed_out_a_faint_line_and_a_dark_one_still_match() {
        // Two revisions of a sheet: a bay line two points from a light grey bay fill, pale in the
        // old and black in the new. Zoomed out, line and fill share pixels.
        let bay = |grey: f32| format!("0.85 g 52 10 48 80 re f {grey} G 1 w 49 10 m 49 90 l S\n");
        let mut s = Session::new();
        let old = s.open("old.pdf", None, Arc::new(pdf(200, 100, &bay(0.85))), None).unwrap();
        let new = s.open("new.pdf", None, Arc::new(pdf(200, 100, &bay(0.0))), None).unwrap();
        let mut r = s.overlay_renderer(old, new).unwrap();
        let shown = |r: &mut OverlayRenderer, scale: f32| {
            let size = [(200.0 * scale) as u32, (100.0 * scale) as u32];
            let req = OverlayRequest {
                old_page: 0,
                new_page: 0,
                scale,
                origin: [0.0, 0.0],
                size,
                placement: Placement::default(),
                style: OverlayStyle::default(),
            };
            let image = r.render(req);
            px(&image.rgba, size[0], (49.0 * scale) as u32, (50.0 * scale) as u32)
        };
        let grey = |[r0, g0, b0]: [u8; 3]| r0.abs_diff(g0) < 24 && g0.abs_diff(b0) < 24;
        let close = shown(&mut r, 4.0);
        assert!(grey(close), "close up, the line is the same in both: {close:?}");
        let far = shown(&mut r, 0.25);
        assert!(grey(far), "zoomed out it still is, not the new revision's colour: {far:?}");
    }

    #[test]
    fn faint_lines_become_solid_and_fills_keep_their_shade() {
        let mut ink = sheet(20, 40);
        solidify(&mut ink, 40, 40, 2);
        assert_eq!(ink[20 * 40 + 5], 255, "a pale line counts as full ink");
        assert_eq!(ink[20 * 40 + 25], 40, "a fill keeps its shade");
        assert_eq!(ink[20 * 40 + 15], 40, "and its edge");
        assert_eq!(ink[2 * 40 + 25], 0, "paper stays paper");
        let mut ink = sheet(2, 0);
        solidify(&mut ink, 40, 40, 2);
        assert_eq!(ink[20 * 40 + 5], 0, "below the faintest line, noise stays out");
    }

    #[test]
    fn a_detail_drawn_pale_in_one_revision_and_black_in_the_other_is_the_same_detail() {
        let (mut old, mut new) = (sheet(20, 40), sheet(255, 40));
        solidify(&mut old, 40, 40, 2);
        solidify(&mut new, 40, 40, 2);
        let out = blend(Some(&old), Some(&new), 40 * 40, &OverlayStyle::default());
        assert_eq!(px(&out, 40, 5, 20), [0, 0, 0], "the same line, whatever its shade");
        let fill = px(&out, 40, 25, 20);
        assert!(fill.iter().all(|&c| c > 180) && fill[0] == fill[1] && fill[1] == fill[2], "the shared fill stays a light grey: {fill:?}");
        // Comparing shades, the black side shows in its colour.
        let (old, new) = (sheet(20, 40), sheet(255, 40));
        let exact = OverlayStyle { solid_lines: false, ..Default::default() };
        let out = blend(Some(&old), Some(&new), 40 * 40, &exact);
        assert_eq!(px(&out, 40, 5, 20), [18, 127, 127], "teal, a little darker for the pale line both draw");
    }

    #[test]
    fn two_points_align_a_moved_and_scaled_sheet() {
        // The new sheet is the old one at 1.5 times, moved 40 right and 10 down.
        let old = [[100.0, 100.0], [300.0, 200.0]];
        let new = old.map(|[x, y]| [1.5 * x + 40.0, 1.5 * y + 10.0]);
        let p = Placement::from_points(old, new).unwrap();
        assert!((p.scale - 1.5).abs() < 1e-9 && (p.offset[0] - 40.0).abs() < 1e-9 && (p.offset[1] - 10.0).abs() < 1e-9, "{p:?}");
        assert!(Placement::turn_between(old, new).abs() < 1e-9);
        assert!(Placement::from_points([[0.0, 0.0], [0.5, 0.0]], new).is_none(), "points too close to measure by");
        assert!(Placement::from_points(old, [[0.0, 0.0], [f64::NAN, 1.0]]).is_none());
        let turned = [[100.0, 100.0], [100.0, 300.0]];
        assert!((Placement::turn_between([[0.0, 0.0], [1.0, 0.0]], [[0.0, 0.0], [0.0, 1.0]]) - 90.0).abs() < 1e-9);
        assert!(Placement::from_points(old, turned).is_some(), "a turn still gives a placement; the view warns about it");
    }

    #[test]
    fn ink_reads_darkness_over_white_whatever_the_colour() {
        assert_eq!(ink_of_pixel([255, 255, 255, 255]), 0);
        assert_eq!(ink_of_pixel([0, 0, 0, 255]), 255);
        assert_eq!(ink_of_pixel([0, 0, 0, 0]), 0, "nothing drawn is paper");
        let blue = ink_of_pixel([0, 0, 255, 255]);
        let yellow = ink_of_pixel([255, 255, 0, 255]);
        assert!(blue > 200 && yellow < 30, "dark blue reads dark, yellow light: {blue} {yellow}");
    }

    /// A one-page PDF of `w` × `h` points drawing `content`.
    fn pdf(w: u32, h: u32, content: &str) -> Vec<u8> {
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] /Contents 4 0 R >>"),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        ];
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut at = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            at.push(out.len());
            out.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).bytes());
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).bytes());
        for a in at {
            out.extend(format!("{a:010} 00000 n \n").bytes());
        }
        out.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).bytes());
        out
    }

    /// Two revisions of a 200 × 100 sheet: a wall at x = 50 in both, and one at x = 150 only in
    /// the new. At 1 pixel a point the shared wall is black, the new one teal.
    fn revisions() -> (Session, DocId, DocId) {
        let wall = |x: u32| format!("0 0 0 RG 4 w {x} 10 m {x} 90 l S\n");
        let mut s = Session::new();
        let old = s.open("old.pdf", None, Arc::new(pdf(200, 100, &wall(50))), None).unwrap();
        let new = s.open("new.pdf", None, Arc::new(pdf(200, 100, &(wall(50) + &wall(150)))), None).unwrap();
        (s, old, new)
    }

    #[test]
    fn an_overlay_shows_what_both_revisions_draw_in_black_and_what_is_new_in_teal() {
        let (s, old, new) = revisions();
        let mut r = s.overlay_renderer(old, new).unwrap();
        let req = OverlayRequest {
            old_page: 0,
            new_page: 0,
            scale: 1.0,
            origin: [0.0, 0.0],
            size: [200, 100],
            placement: Placement::default(),
            style: OverlayStyle::default(),
        };
        let image = r.render(req);
        assert!(image.errors.is_empty(), "{:?}", image.errors);
        assert_eq!((image.width, image.height), (200, 100));
        assert_eq!(px(&image.rgba, 200, 50, 50), [0, 0, 0], "the wall in both");
        assert_eq!(px(&image.rgba, 200, 150, 50), [0, 128, 128], "the new wall");
        assert_eq!(px(&image.rgba, 200, 100, 50), [255, 255, 255], "paper");

        // The old sheet moved 20 points right on the new: its wall now stands alone, in red.
        let moved = OverlayRequest { placement: Placement { scale: 1.0, offset: [20.0, 0.0] }, ..req };
        let image = r.render(moved);
        assert_eq!(px(&image.rgba, 200, 70, 50), [255, 0, 0], "the old wall, moved");
        assert_eq!(px(&image.rgba, 200, 50, 50), [0, 128, 128], "the new wall where the old one was");

        // A tile of the right half at twice the size.
        let half = OverlayRequest { scale: 2.0, origin: [200.0, 0.0], size: [200, 200], ..req };
        let image = r.render(half);
        assert_eq!(px(&image.rgba, 200, 100, 100), [0, 128, 128], "the new wall at x = 150 points, 300 pixels");
        assert_eq!(px(&image.rgba, 200, 10, 100), [255, 255, 255]);

        // Left of the new page: the old sheet placed 30 points further left still shows there.
        let left = OverlayRequest { origin: [-40.0, 0.0], size: [60, 100], placement: Placement { scale: 1.0, offset: [-80.0, 0.0] }, ..req };
        let image = r.render(left);
        assert_eq!(px(&image.rgba, 60, 10, 50), [255, 0, 0], "the old wall at x = -30, pixel 10 of a region from -40");
        assert_eq!(px(&image.rgba, 60, 50, 50), [255, 255, 255], "nothing at x = 10");
    }

    #[test]
    fn a_whole_page_overlay_covers_the_page_and_a_missing_page_is_an_error() {
        let (s, old, new) = revisions();
        let page = PageOverlay { old_page: 0, new_page: 0, dpi: 144.0, placement: Placement::default(), style: OverlayStyle::default() };
        let image = s.overlay_page(old, new, page).unwrap();
        assert!(image.width > 200 && image.height > 100, "finer than a pixel a point: {}x{}", image.width, image.height);
        assert!(s.overlay_page(old, new, PageOverlay { old_page: 3, ..page }).is_err());
        assert!(s.overlay_page(old, new, PageOverlay { new_page: 3, ..page }).is_err());
    }
    #[test]
    fn a_page_taller_than_one_render_tile_is_drawn_to_its_foot() {
        // At 2 pixels a point the sheet is 4400 pixels tall, past one tile of the renderer; the
        // new revision adds a mark at its foot.
        let mut s = Session::new();
        let old = s.open("old.pdf", None, Arc::new(pdf(100, 2200, "")), None).unwrap();
        let new = s.open("new.pdf", None, Arc::new(pdf(100, 2200, "0 0 0 rg 10 5 80 20 re f\n")), None).unwrap();
        let mut r = s.overlay_renderer(old, new).unwrap();
        let style = OverlayStyle { solid_lines: false, ..Default::default() };
        let size = [200, 4400];
        let req = OverlayRequest { old_page: 0, new_page: 0, scale: 2.0, origin: [0.0, 0.0], size, placement: Placement::default(), style };
        let image = r.render(req);
        assert!(image.errors.is_empty(), "{:?}", image.errors);
        assert_eq!(px(&image.rgba, size[0], 100, size[1] - 30), [0, 128, 128], "the new mark at the foot of the sheet");
    }

    #[test]
    fn a_page_wider_than_the_largest_render_is_refused_not_cut() {
        let mut s = Session::new();
        let old = s.open("old.pdf", None, Arc::new(pdf(5000, 20, "")), None).unwrap();
        let new = s.open("new.pdf", None, Arc::new(pdf(5000, 20, "")), None).unwrap();
        let page = PageOverlay { old_page: 0, new_page: 0, dpi: 300.0, placement: Placement::default(), style: OverlayStyle::default() };
        assert!(s.overlay_page(old, new, page).is_err(), "past the widest render at 300 dpi");
        assert!(s.overlay_page(old, new, PageOverlay { dpi: 72.0, ..page }).is_ok(), "within it at 72");
    }

    #[test]
    fn an_unusable_placement_says_so_and_still_draws_the_new_revision() {
        let (s, old, new) = revisions();
        let mut r = s.overlay_renderer(old, new).unwrap();
        let placement = Placement { scale: f64::NAN, offset: [0.0, 0.0] };
        let req =
            OverlayRequest { old_page: 0, new_page: 0, scale: 1.0, origin: [0.0, 0.0], size: [200, 100], placement, style: OverlayStyle::default() };
        let image = r.render(req);
        assert!(!image.errors.is_empty(), "the old revision left out is said");
        assert_eq!(px(&image.rgba, 200, 150, 50), [0, 128, 128], "the new revision is still drawn");
    }

    #[test]
    fn a_region_matches_the_same_pixels_of_the_whole_page() {
        // A pale line two points wide from x = 98 to 100: a region starting at x = 98 holds all
        // of its width but none of the paper left of it, and must still find it a line.
        let bay = "0.85 G 2 w 99 10 m 99 90 l S\n";
        let mut s = Session::new();
        let old = s.open("old.pdf", None, Arc::new(pdf(200, 100, bay)), None).unwrap();
        let new = s.open("new.pdf", None, Arc::new(pdf(200, 100, bay)), None).unwrap();
        let mut r = s.overlay_renderer(old, new).unwrap();
        let whole = OverlayRequest {
            old_page: 0,
            new_page: 0,
            scale: 1.0,
            origin: [0.0, 0.0],
            size: [200, 100],
            placement: Placement::default(),
            style: OverlayStyle::default(),
        };
        let all = r.render(whole);
        let part = r.render(OverlayRequest { origin: [98.0, 0.0], size: [60, 100], ..whole });
        let (a, b) = (px(&all.rgba, 200, 98, 50), px(&part.rgba, 60, 0, 50));
        assert!(a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 8), "the same pixel, whole or in a region: {a:?} {b:?}");
    }

    #[test]
    fn what_only_a_larger_old_sheet_draws_past_the_new_one_shows_red() {
        // The old sheet is 600 × 450 points with a wall at x = 500, past the new 400 × 300 sheet.
        let mut s = Session::new();
        let old = s.open("old.pdf", None, Arc::new(pdf(600, 450, "0 0 0 RG 4 w 500 10 m 500 440 l S\n")), None).unwrap();
        let new = s.open("new.pdf", None, Arc::new(pdf(400, 300, "")), None).unwrap();
        let page = PageOverlay { old_page: 0, new_page: 0, dpi: 72.0, placement: Placement::default(), style: OverlayStyle::default() };
        let image = s.overlay_page(old, new, page).unwrap();
        assert_eq!((image.width, image.height), (600, 450), "the image covers both sheets");
        assert_eq!(px(&image.rgba, 600, 500, 200), [255, 0, 0], "the old wall past the new sheet, in red");
        assert_eq!(image.request.origin, [0.0, 0.0], "the new sheet's corner is the image's");

        // Placed up and left of the new sheet, the image starts there.
        let moved = PageOverlay { placement: Placement { scale: 1.0, offset: [-50.0, -20.0] }, ..page };
        let image = s.overlay_page(old, new, moved).unwrap();
        assert_eq!(image.request.origin, [-50.0, -20.0]);
        assert_eq!((image.width, image.height), (600, 450));
        assert_eq!(px(&image.rgba, 600, 500, 200), [255, 0, 0], "the wall, at its place on the old sheet");
    }

    #[test]
    fn a_mark_at_the_edge_of_a_page_shows_at_any_dpi() {
        // 600 points at 150 dpi is 1249.99... pixels: the last, partly covered, column is drawn.
        let mut s = Session::new();
        let old = s.open("old.pdf", None, Arc::new(pdf(600, 600, "")), None).unwrap();
        let new = s.open("new.pdf", None, Arc::new(pdf(600, 600, "0 0 0 rg 599.6 0 0.4 600 re f\n")), None).unwrap();
        for dpi in [144.0, 150.0] {
            let page = PageOverlay { old_page: 0, new_page: 0, dpi, placement: Placement::default(), style: OverlayStyle::default() };
            let image = s.overlay_page(old, new, page).unwrap();
            let last = image.width - 1;
            assert_eq!(image.width, (600.0 * dpi / 72.0_f32).ceil() as u32, "{dpi} dpi");
            let [r, g, b] = px(&image.rgba, image.width, last, 300);
            assert!(r < 128 && g == b, "the edge mark in the new colour at {dpi} dpi: {:?}", [r, g, b]);
        }
    }

    #[test]
    fn an_old_sheet_scaled_past_what_can_be_drawn_says_so() {
        let (s, old, new) = revisions();
        let mut r = s.overlay_renderer(old, new).unwrap();
        let placement = Placement { scale: 1000.0, offset: [0.0, 0.0] };
        let req =
            OverlayRequest { old_page: 0, new_page: 0, scale: 1.0, origin: [0.0, 0.0], size: [200, 100], placement, style: OverlayStyle::default() };
        let image = r.render(req);
        assert!(image.errors.iter().any(|e| e.contains("0.01 to 400")), "{:?}", image.errors);
        assert_eq!(px(&image.rgba, 200, 150, 50), [0, 128, 128], "the new revision is still drawn");
    }

    /// A one-page `w` × `h` point sheet drawing `content`, in `s`.
    fn open(s: &mut Session, w: u32, h: u32, content: &str) -> DocId {
        s.open("sheet.pdf", None, Arc::new(pdf(w, h, content)), None).unwrap()
    }

    #[test]
    fn a_placement_past_any_image_is_an_error() {
        let (s, old, new) = revisions();
        let placement = Placement { scale: 1.0, offset: [1e39, 0.0] };
        let page = PageOverlay { old_page: 0, new_page: 0, dpi: 72.0, placement, style: OverlayStyle::default() };
        assert!(s.overlay_page(old, new, page).is_err());
    }

    #[test]
    fn an_overlay_too_large_names_the_largest_dpi_that_fits() {
        // An A0 sheet.
        let mut s = Session::new();
        let (old, new) = (open(&mut s, 2384, 3370, ""), open(&mut s, 2384, 3370, ""));
        let page = PageOverlay { old_page: 0, new_page: 0, dpi: 300.0, placement: Placement::default(), style: OverlayStyle::default() };
        let size = [2384.0, 3370.0];
        let most = largest_dpi(size, size, page.placement).unwrap();
        let error = s.overlay_page(old, new, page).unwrap_err().to_string();
        assert!(error.contains(&format!("use {most} dpi or lower")), "{error}");
        let at = |dpi: u32| fits(Extent::of(size, Some(size), page.placement, dpi as f32 / 72.0).size);
        assert!(at(most) && !at(most + 1), "{most}");
    }

    #[test]
    fn the_smallest_and_largest_scales_draw() {
        let (s, old, new) = revisions();
        let mut r = s.overlay_renderer(old, new).unwrap();
        let style = OverlayStyle { solid_lines: false, ..Default::default() };
        for scale in [0.01, 400.0] {
            let req = OverlayRequest { old_page: 0, new_page: 0, scale, origin: [0.0, 0.0], size: [2, 1], placement: Placement::default(), style };
            let image = r.render(req);
            assert!(image.errors.is_empty() && !image.rgba.is_empty(), "{scale}: {:?}", image.errors);
        }
    }

    #[test]
    fn a_region_matches_the_whole_when_the_old_sheet_is_the_larger() {
        // Pale lines half a point wide: how finely they are drawn decides which count as lines.
        let lines: String = (0..20).map(|i| format!("0.8 G 0.5 w {0} 2000 m {0} 2800 l S\n", 100.3 + 31.7 * f64::from(i))).collect();
        let mut s = Session::new();
        let (old, new) = (open(&mut s, 2900, 2900, &lines), open(&mut s, 1000, 1000, ""));
        let mut r = s.overlay_renderer(old, new).unwrap();
        let (placement, style) = (Placement::default(), OverlayStyle::default());
        let whole = OverlayRequest { old_page: 0, new_page: 0, scale: 1.0, origin: [0.0, 0.0], size: [2900, 2900], placement, style };
        let all = r.render(whole);
        let part = r.render(OverlayRequest { origin: [80.0, 300.0], size: [300, 40], ..whole });
        for (x, y) in (0..300).flat_map(|x| [(x, 5), (x, 30)]) {
            assert_eq!(px(&part.rgba, 300, x, y), px(&all.rgba, 2900, x + 80, y + 300), "at {x}, {y}");
        }
        assert!(part.rgba.iter().any(|&v| v < 128), "the lines show");
    }

    #[test]
    fn a_page_past_every_size_draws_a_region_without_overflow() {
        assert_eq!(supersample(1.0, [f64::from(u32::MAX), 1e9]), 1);
        assert_eq!(supersample(1.0, [f64::INFINITY, 1.0]), 1);
        assert_eq!(supersample(1.0, [100.0, 100.0]), 2);
    }

    #[test]
    fn with_neither_revision_drawn_there_is_no_image() {
        let (s, old, new) = revisions();
        let mut r = s.overlay_renderer(old, new).unwrap();
        let placement = Placement { scale: f64::NAN, offset: [0.0, 0.0] };
        let style = OverlayStyle::default();
        let req = OverlayRequest { old_page: 0, new_page: 9, scale: 1.0, origin: [0.0, 0.0], size: [200, 100], placement, style };
        let image = r.render(req);
        assert!(image.rgba.is_empty(), "not a blank image, which reads as no change");
        assert_eq!(image.errors.len(), 2, "{:?}", image.errors);
    }

    #[test]
    fn a_placement_a_hair_off_a_pixel_still_lines_up() {
        // The old wall is 48 points right of the new: 100 pixels at 150 dpi, give or take noise.
        let wall = |x: u32| format!("0 0 0 RG 4 w {x} 10 m {x} 90 l S\n");
        let mut s = Session::new();
        let (old, new) = (open(&mut s, 200, 100, &wall(98)), open(&mut s, 200, 100, &wall(50)));
        let mut r = s.overlay_renderer(old, new).unwrap();
        let placement = Placement { scale: 1.0, offset: [-48.0, 0.0] };
        let style = OverlayStyle { solid_lines: false, ..Default::default() };
        let req = OverlayRequest { old_page: 0, new_page: 0, scale: 150.0 / 72.0, origin: [0.0, 0.0], size: [200, 200], placement, style };
        let image = r.render(req);
        for x in 0..200 {
            let [r, g, b] = px(&image.rgba, 200, x, 100);
            assert!(r.abs_diff(g) < 12 && g.abs_diff(b) < 12, "coloured at {x}: {:?}", [r, g, b]);
        }
    }

    #[test]
    fn a_placement_half_a_pixel_off_is_the_same_in_a_region_and_the_whole() {
        let mut s = Session::new();
        let (old, new) = (open(&mut s, 200, 100, "0 0 0 rg 50 0 1 100 re f\n"), open(&mut s, 200, 100, ""));
        let mut r = s.overlay_renderer(old, new).unwrap();
        let style = OverlayStyle { solid_lines: false, ..Default::default() };
        for x in [0.5, -0.5] {
            let placement = Placement { scale: 1.0, offset: [x, 0.0] };
            let whole = OverlayRequest { old_page: 0, new_page: 0, scale: 1.0, origin: [0.0, 0.0], size: [200, 100], placement, style };
            let all = r.render(whole);
            let part = r.render(OverlayRequest { origin: [40.0, 0.0], size: [60, 100], ..whole });
            for x in 0..60 {
                assert_eq!(px(&part.rgba, 60, x, 50), px(&all.rgba, 200, x + 40, 50), "at {x}");
            }
        }
    }

    #[test]
    fn an_old_page_takes_room_only_when_it_is_drawn() {
        // A page of one point, black, over a 200 × 100 point sheet.
        let mut s = Session::new();
        let (old, new) = (open(&mut s, 1, 1, "0 0 0 rg 0 0 1 1 re f\n"), open(&mut s, 200, 100, ""));
        let style = OverlayStyle::default();
        let at = |scale: f64| {
            let placement = Placement { scale, offset: [0.0, 0.0] };
            s.overlay_page(old, new, PageOverlay { old_page: 0, new_page: 0, dpi: 72.0, placement, style }).unwrap()
        };
        let drawn = at(250.0);
        assert_eq!((drawn.width, drawn.height), (250, 250));
        assert!(drawn.errors.is_empty(), "{:?}", drawn.errors);
        assert_eq!(px(&drawn.rgba, 250, 225, 225), [255, 0, 0], "the old page, past the new one");
        let left_out = at(500.0);
        assert_eq!((left_out.width, left_out.height), (200, 100), "no blank room for it");
        assert_eq!(left_out.errors.len(), 1, "{:?}", left_out.errors);
    }

    #[test]
    fn a_placement_past_any_number_says_so() {
        let (s, old, new) = revisions();
        let mut r = s.overlay_renderer(old, new).unwrap();
        let placement = Placement { scale: 1.0, offset: [1e308, 0.0] };
        let style = OverlayStyle { solid_lines: false, ..Default::default() };
        let req = OverlayRequest { old_page: 0, new_page: 0, scale: 2.0, origin: [0.0, 0.0], size: [400, 200], placement, style };
        let image = r.render(req);
        assert_eq!(image.errors, [UNPLACED]);
        assert_eq!(px(&image.rgba, 400, 300, 100), [0, 128, 128], "the new revision is still drawn");
    }

    #[test]
    fn no_edge_of_a_placed_page_is_cut_off() {
        // The old page is black to its edges; drawn with room to spare, it shows nothing past
        // what the whole-page image covers, wherever it is placed and however fine the ink.
        let mut s = Session::new();
        let (old, new) = (open(&mut s, 31, 23, "0 0 0 rg 0 0 31 23 re f\n"), open(&mut s, 30, 20, ""));
        let mut r = s.overlay_renderer(old, new).unwrap();
        for dpi in [36.0, 72.0, 100.0, 144.0] {
            for solid_lines in [false, true] {
                for at in [-7.3, -0.5, -0.26, 0.0, 0.3, 0.5, 0.74, 5.9] {
                    for size in [0.97, 1.0, 1.013] {
                        let placement = Placement { scale: size, offset: [at, -at] };
                        let style = OverlayStyle { solid_lines, ..Default::default() };
                        let whole = s.overlay_page(old, new, PageOverlay { old_page: 0, new_page: 0, dpi, placement, style }).unwrap();
                        let [ox, oy] = whole.request.origin;
                        let (w, h) = (whole.width + 8, whole.height + 8);
                        let roomy = r.render(OverlayRequest { origin: [ox - 4.0, oy - 4.0], size: [w, h], ..whole.request });
                        for (x, y) in (0..h).flat_map(|y| (0..w).map(move |x| (x, y))) {
                            let inside = (4..w - 4).contains(&x) && (4..h - 4).contains(&y);
                            let want = if inside { px(&whole.rgba, whole.width, x - 4, y - 4) } else { [255; 3] };
                            let near = px(&roomy.rgba, w, x, y).iter().zip(want).all(|(a, b)| a.abs_diff(b) < 6);
                            assert!(near, "{dpi} dpi, solid {solid_lines}, at {at}, size {size}: pixel {x}, {y}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_image_holds_every_column_of_a_placed_page() {
        // Each old page's width and offset in points: the last is just short of a whole pixel.
        for (width, offset) in [(100.15, 0.3), (100.0, -0.3), (100.3, 12.0), (100.0095, 0.49505), (100.0095, -0.50495)] {
            for dpi in [72.0, 144.0, 150.0] {
                let scale = dpi / 72.0;
                let placement = Placement { scale: 1.0, offset: [offset, 0.0] };
                let Extent { origin, size } = Extent::of([100.0, 100.0], Some([width, 100.0]), placement, scale);
                let left = (offset * f64::from(scale)).round();
                let right = left + f64::from(device_pixels(width, scale));
                assert!(
                    origin[0] <= left && right <= origin[0] + size[0],
                    "{width} wide at {offset}, {dpi} dpi: {left}..{right} in {origin:?} {size:?}"
                );
            }
        }
    }
}
