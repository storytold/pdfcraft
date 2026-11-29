//! Source ▸ File's picture in the watermark and background preview: rendered off the UI thread
//! the way OK brings the file in ([`pdfcraft_engine::mark_picture`]), laid out where OK puts it,
//! and drawn on top of the page or behind it.

use std::sync::Arc;

use egui::emath::Rot2;
use egui::{Color32, Pos2, Rect, pos2, vec2};

/// Pixels along the longer side of the picture as rendered for the preview, whose page is at
/// most 190 points across: sharp on a screen of more than twice that density.
pub(super) const PICTURE_SIDE: u32 = 512;

/// A page with a picture behind it is drawn as a grid of cells this many screen points across,
/// each corner coloured by the picture.
const CELL: f32 = 2.0;

/// The picture as the engine rendered it, checked, with its summed-area table: made on a job,
/// uploaded on the UI thread.
pub(super) struct Rendered {
    picture: pdfcraft_engine::MarkPicture,
    pixels: [usize; 2],
    sums: Vec<[u32; 4]>,
}

impl Rendered {
    /// A raster that doesn't add up, or is larger than asked for, is refused, never uploaded.
    pub(super) fn new(picture: pdfcraft_engine::MarkPicture) -> Result<Self, String> {
        let [w, h] = [picture.width, picture.height].map(|v| v as usize);
        // A pixel over for rounding.
        let side = PICTURE_SIDE as usize + 1;
        if w == 0 || h == 0 || w > side || h > side {
            return Err(format!("the picture came back {w}×{h} pixels"));
        }
        if w.checked_mul(h).and_then(|n| n.checked_mul(4)) != Some(picture.rgba.len()) {
            return Err("the picture came back incomplete".into());
        }
        let sums = summed(&picture.rgba, w);
        Ok(Self { picture, pixels: [w, h], sums })
    }
}

/// The summed-area table of premultiplied RGBA pixels `w` wide (at least 1): entry
/// `y × (w + 1) + x` holds the channel sums of the pixels above and left of (x, y), so the mean
/// of any box takes four look-ups whatever its size.
fn summed(rgba: &[u8], w: usize) -> Vec<[u32; 4]> {
    let stride = w.saturating_mul(4).max(4);
    let mut table = Vec::with_capacity((w + 1).saturating_mul(rgba.len() / stride + 1));
    table.resize(w + 1, [0u32; 4]);
    for (y, row) in rgba.chunks_exact(stride).enumerate() {
        table.push([0; 4]);
        let mut run = [0u32; 4];
        for (x, px) in row.as_chunks::<4>().0.iter().enumerate() {
            for (r, &c) in run.iter_mut().zip(px) {
                *r = r.saturating_add(u32::from(c));
            }
            let above = table.get(y * (w + 1) + x + 1).copied().unwrap_or_default();
            table.push(std::array::from_fn(|k| above[k].saturating_add(run[k])));
        }
    }
    table
}

/// The picture, uploaded: a texture, and its sums for drawing it behind the page.
#[derive(Clone)]
pub(super) struct Picture {
    tex: egui::TextureHandle,
    /// Its size in pixels, and its summed-area table ([`summed`]).
    pixels: [usize; 2],
    sums: Arc<Vec<[u32; 4]>>,
    /// Its size in points, which OK fits to the page.
    size: (f64, f64),
}

impl Picture {
    pub(super) fn upload(ctx: &egui::Context, r: Rendered) -> Self {
        let image = crate::canvas::texture_image(r.pixels, r.picture.rgba);
        let tex = ctx.load_texture("mark-file-picture", image, egui::TextureOptions::LINEAR);
        Self { tex, pixels: r.pixels, sums: Arc::new(r.sums), size: r.picture.size }
    }

    /// Its mean colour over a box ([`box_mean`]).
    fn mean(&self, u: [f32; 2], v: [f32; 2]) -> Color32 {
        box_mean(&self.sums, self.pixels, u, v)
    }
}

/// The mean colour (premultiplied) of a picture `pixels` in size, from its summed-area table
/// `sums` ([`summed`]), over the box `u` × `v` (from and to, 0–1 across and down). What of the
/// box lies outside the picture is transparent.
fn box_mean(sums: &[[u32; 4]], pixels: [usize; 2], u: [f32; 2], v: [f32; 2]) -> Color32 {
    let [w, h] = pixels;
    // The box's edges in whole pixels, at least one pixel across.
    let edges = |f: [f32; 2], n: usize| {
        let from = (f[0] * n as f32).round() as i64;
        (from, ((f[1] * n as f32).round() as i64).max(from.saturating_add(1)))
    };
    let ((x0, x1), (y0, y1)) = (edges(u, w), edges(v, h));
    let area = x1.saturating_sub(x0).saturating_mul(y1.saturating_sub(y0)).max(1).unsigned_abs();
    let clamp = |e: i64, n: usize| e.clamp(0, n as i64) as usize;
    let at = |x: i64, y: i64| sums.get(clamp(y, h) * (w + 1) + clamp(x, w)).copied().unwrap_or_default();
    let (a, b, c, d) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
    let channel = |k: usize| {
        let sum = (u64::from(d[k]) + u64::from(a[k])).saturating_sub(u64::from(b[k]) + u64::from(c[k]));
        ((sum + area / 2) / area).min(255) as u8
    };
    Color32::from_rgba_premultiplied(channel(0), channel(1), channel(2), channel(3))
}

/// The file (by identity) and page (0-based) a picture is rendered for.
#[derive(Clone)]
pub(super) struct FileKey {
    pub(super) bytes: Arc<Vec<u8>>,
    pub(super) page: usize,
}

impl PartialEq for FileKey {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.bytes, &other.bytes) && self.page == other.page
    }
}

impl Eq for FileKey {}

impl std::hash::Hash for FileKey {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        Arc::as_ptr(&self.bytes).hash(h);
        self.page.hash(h);
    }
}

/// Where the preview draws the picture: over the page, behind its content (multiplying the
/// page's own picture `page`, a white sheet without one), or not at all, because the page's own
/// backdrop will hide it after OK.
#[derive(Clone, Copy)]
pub(super) enum Layer {
    Over,
    Behind(Option<egui::TextureId>),
    Hidden,
}

/// A picture mark as OK draws it: its scale relative to the page, its turn (degrees
/// counter-clockwise), its offset from the page centre (points, right and up) and its opacity.
#[derive(Clone, Copy)]
pub(super) struct PictureMark<'a> {
    pub(super) picture: &'a Picture,
    pub(super) scale: f64,
    pub(super) rotation: f64,
    pub(super) offset: [f64; 2],
    pub(super) opacity: f64,
}

impl<'a> PictureMark<'a> {
    /// Laid out on the page drawn as `page`, at `s` pixels a point, where `picture` in
    /// `pdfcraft-edit` puts it: fitted to the page at its scale, centred plus its offset, turned.
    fn place(self, page: Rect, s: f32) -> Placed<'a> {
        let finite = |v: f64| if v.is_finite() { v } else { 0.0 };
        let (w, h) = (f64::from(page.width() / s), f64::from(page.height() / s));
        let (sw, sh) = (self.picture.size.0.max(0.01), self.picture.size.1.max(0.01));
        let k = (w / sw).min(h / sh) * if self.scale.is_finite() && self.scale > 0.0 { self.scale } else { 1.0 };
        let centre = page.center() + vec2(finite(self.offset[0]) as f32 * s, -finite(self.offset[1]) as f32 * s);
        Placed {
            picture: self.picture,
            rect: Rect::from_center_size(centre, vec2((sw * k) as f32 * s, (sh * k) as f32 * s)),
            // Counter-clockwise on the page is clockwise-negative on screen.
            turn: Rot2::from_angle(-(finite(self.rotation) as f32).to_radians()),
            opacity: if self.opacity.is_finite() { self.opacity.clamp(0.0, 1.0) as f32 } else { 1.0 },
        }
    }

    /// Draws the mark on the page drawn as `page` at `s` pixels a point, with `painter`, kept to
    /// the page: OK crops a mark at the page edge.
    pub(super) fn paint(self, painter: &egui::Painter, page: Rect, s: f32, layer: Layer) {
        let painter = painter.with_clip_rect(painter.clip_rect().intersect(page));
        let placed = self.place(page, s);
        match layer {
            Layer::Over => {
                painter.add(placed.mesh());
            }
            Layer::Behind(tex) => {
                painter.add(tinted_page(page, tex, |pos| placed.behind(pos)));
            }
            Layer::Hidden => {}
        }
    }
}

/// A picture laid out on the preview's page: its rectangle before the turn, turned about its centre.
struct Placed<'a> {
    picture: &'a Picture,
    rect: Rect,
    turn: Rot2,
    opacity: f32,
}

impl Placed<'_> {
    /// The picture drawn over the page.
    fn mesh(&self) -> egui::Mesh {
        let mut mesh = egui::Mesh::with_texture(self.picture.tex.id());
        mesh.add_rect_with_uv(self.rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE.gamma_multiply(self.opacity));
        mesh.rotate(self.turn, self.rect.center());
        mesh
    }

    /// What shows at `pos`, a corner of the page's grid, where the page is white with the
    /// picture behind it: the picture over white paper, or the paper where the picture isn't.
    /// The picture is averaged over the grid cell around `pos`, so detail finer than a cell is
    /// blended, not picked at random.
    fn behind(&self, pos: Pos2) -> Color32 {
        let local = self.turn.inverse() * (pos - self.rect.center());
        let (u, v) = (local.x / self.rect.width() + 0.5, local.y / self.rect.height() + 0.5);
        let (du, dv) = (CELL / 2.0 / self.rect.width(), CELL / 2.0 / self.rect.height());
        if ![u, v, du, dv].iter().all(|f| f.is_finite()) || u + du < 0.0 || u - du > 1.0 || v + dv < 0.0 || v - dv > 1.0 {
            return Color32::WHITE;
        }
        let c = self.picture.mean([u - du, u + du], [v - dv, v + dv]).gamma_multiply(self.opacity);
        let paper = 255 - c.a();
        Color32::from_rgb(c.r().saturating_add(paper), c.g().saturating_add(paper), c.b().saturating_add(paper))
    }
}

/// The page drawn as `page` from its picture `tex` (a white sheet without one) as a grid of
/// cells, each corner tinted by `tint`: a mesh's colours multiply its texture, which is how what
/// is behind the page's content shows where the page is white.
fn tinted_page(page: Rect, tex: Option<egui::TextureId>, tint: impl Fn(Pos2) -> Color32) -> egui::Mesh {
    let cells = |len: f32| (len / CELL).ceil().clamp(1.0, 512.0) as u32;
    let (cols, rows) = (cells(page.width()), cells(page.height()));
    let mut mesh = egui::Mesh::with_texture(tex.unwrap_or_default());
    for j in 0..=rows {
        for i in 0..=cols {
            let f = vec2(i as f32 / cols as f32, j as f32 / rows as f32);
            let pos = page.min + f * page.size();
            let uv = if tex.is_some() { pos2(f.x, f.y) } else { egui::epaint::WHITE_UV };
            mesh.vertices.push(egui::epaint::Vertex { pos, uv, color: tint(pos) });
        }
    }
    for j in 0..rows {
        for i in 0..cols {
            let a = j * (cols + 1) + i;
            let c = a + cols + 1;
            mesh.add_triangle(a, a + 1, c);
            mesh.add_triangle(a + 1, c + 1, c);
        }
    }
    mesh
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_behind_the_page_is_averaged_over_each_cell() {
        // 2 × 2: opaque red, opaque blue on top; transparent, opaque white below.
        let rgba = [255, 0, 0, 255, 0, 0, 255, 255, 0, 0, 0, 0, 255, 255, 255, 255];
        let sums = summed(&rgba, 2);
        assert_eq!(sums.len(), 9);
        let mean = |u: [f32; 2], v: [f32; 2]| box_mean(&sums, [2, 2], u, v);
        assert_eq!(mean([0.0, 0.5], [0.0, 0.5]), Color32::from_rgb(255, 0, 0), "one pixel");
        assert_eq!(mean([0.5, 1.0], [0.5, 1.0]), Color32::WHITE);
        assert_eq!(mean([0.0, 1.0], [0.0, 0.5]), Color32::from_rgba_premultiplied(128, 0, 128, 255), "red and blue");
        assert_eq!(mean([0.0, 1.0], [0.0, 1.0]), Color32::from_rgba_premultiplied(128, 64, 128, 191), "all four");
        assert_eq!(mean([-1.0, 0.0], [0.0, 1.0]), Color32::TRANSPARENT, "outside the picture");
        assert_eq!(mean([-0.5, 0.5], [0.0, 0.5]), Color32::from_rgba_premultiplied(128, 0, 0, 128), "half outside");
        // Edges that aren't numbers, or are far off, neither panic nor overflow.
        mean([f32::NAN, f32::INFINITY], [f32::NEG_INFINITY, 1e30]);
        assert_eq!(box_mean(&[], [0, 0], [0.0, 1.0], [0.0, 1.0]), Color32::TRANSPARENT, "no pixels");
    }
}
