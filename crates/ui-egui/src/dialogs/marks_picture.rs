//! Source ▸ File's picture in the watermark and background preview: rendered off the UI thread
//! the way OK brings the file in ([`pdfcraft_engine::mark_picture`]), laid out where OK puts it,
//! and drawn on top of the page or behind it.

use std::sync::{Arc, Mutex};

use craft::host::queue::{JobQueue, Priority};
use egui::emath::Rot2;
use egui::{Color32, Rect, pos2, vec2};
use pdfcraft_engine::{DocId, MarkKind, UnmarkedPages};

/// Pixels along the longer side of the picture as rendered for the preview, whose page is at
/// most 190 points across: sharp on a screen of more than twice that density.
pub(super) const PICTURE_SIDE: u32 = 512;

/// The picture as the engine rendered it, checked: made on a job, uploaded on the UI thread.
pub(super) struct Rendered {
    picture: pdfcraft_engine::MarkPicture,
    pixels: [usize; 2],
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
        Ok(Self { picture, pixels: [w, h] })
    }
}

/// The picture, uploaded.
#[derive(Clone)]
pub(super) struct Picture {
    tex: egui::TextureHandle,
    /// Its size in points, which OK fits to the page.
    size: (f64, f64),
}

impl Picture {
    pub(super) fn upload(ctx: &egui::Context, r: Rendered) -> Self {
        let image = crate::canvas::texture_image(r.pixels, r.picture.rgba);
        let tex = ctx.load_texture("mark-file-picture", image, egui::TextureOptions::LINEAR);
        Self { tex, size: r.picture.size }
    }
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

/// Where the preview draws the picture: over the page; behind its content, over white paper and
/// under the page on a transparent sheet ([`Glass`]), which covers it wherever the page paints;
/// or not at all, because the page's own backdrop will hide it after OK, or the sheet isn't
/// rendered yet.
#[derive(Clone, Copy)]
pub(super) enum Layer {
    Over,
    Behind(egui::TextureId),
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
            Layer::Behind(glass) => {
                let full = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                let mut paper = egui::Mesh::default();
                paper.add_colored_rect(page, Color32::WHITE);
                painter.add(paper);
                painter.add(placed.mesh());
                let mut sheet = egui::Mesh::with_texture(glass);
                sheet.add_rect_with_uv(page, full, Color32::WHITE);
                painter.add(sheet);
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
}

/// What a sheet render is for: the document version, whether Update takes its marks away and
/// whether the white backdrops go, the page and the scale (×1000) it is drawn at.
type GlassKey = (DocId, u64, bool, bool, usize, u32);
/// The pages a sheet is made from: a [`GlassKey`] without its page and scale.
type GlassVersion = (DocId, u64, bool, bool);

/// The page shown on a transparent sheet ([`pdfcraft_engine::Document::pages_on_glass`]), drawn
/// over a picture behind the page so the picture shows only where the page paints nothing. The
/// pages are made once per document version and Update choice; only the page shown is kept.
pub(super) struct Glass {
    pages: Option<(GlassVersion, Option<Arc<Mutex<UnmarkedPages>>>)>,
    renders: JobQueue<GlassKey, Result<egui::ColorImage, String>>,
    shown: Option<(GlassKey, egui::TextureHandle)>,
    failed: Option<GlassKey>,
}

impl Glass {
    pub(super) fn new(renders: JobQueue<GlassKey, Result<egui::ColorImage, String>>) -> Self {
        Self { pages: None, renders, shown: None, failed: None }
    }

    /// `page` of `doc` on the sheet at `scale` pixels a point, without its marks of `without`
    /// and, with `replace_backdrops`, its white backdrop: `None` while it renders, or when it
    /// can't be.
    pub(super) fn texture(
        &mut self,
        ctx: &egui::Context,
        doc: &pdfcraft_engine::Document,
        without: Option<MarkKind>,
        replace_backdrops: bool,
        page: usize,
        scale: f32,
    ) -> Option<egui::TextureId> {
        let version = (doc.id, doc.edit_generation(), without.is_some(), replace_backdrops);
        if self.pages.as_ref().map(|p| p.0) != Some(version) {
            self.renders.reprioritize(|_, _| None);
            self.shown = None;
            self.failed = None;
            self.pages = Some((version, doc.pages_on_glass(without, replace_backdrops).ok().map(|p| Arc::new(Mutex::new(p)))));
        }
        let want = (version.0, version.1, version.2, version.3, page, glass_scale(scale)?);
        while let Some(done) = self.renders.try_recv() {
            match done.result {
                Ok(image) if done.key == want => {
                    self.shown = Some((want, ctx.load_texture("marks-preview-glass", image, egui::TextureOptions::LINEAR)))
                }
                Err(_) if done.key == want => self.failed = Some(want),
                _ => {}
            }
        }
        if let Some((key, tex)) = &self.shown
            && *key == want
        {
            return Some(tex.id());
        }
        let pages = self.pages.as_ref()?.1.clone()?;
        if self.failed != Some(want) && !self.renders.contains(&want) {
            self.renders.reprioritize(|_, _| None);
            self.renders.submit(want, Priority::VISIBLE, move |cancel| {
                if cancel.is_cancelled() {
                    return Err("cancelled".to_string());
                }
                let mut pages = pages.lock().map_err(|_| "the pages are unavailable".to_string())?;
                let out = pages.render_page(page, scale).map_err(|e| e.to_string())?;
                Ok(crate::canvas::texture_image([out.width as usize, out.height as usize], out.rgba))
            });
        }
        #[cfg(target_arch = "wasm32")]
        self.renders.run_inline(1);
        None
    }
}

/// `scale` ×1000 for a [`GlassKey`], or `None` when it is not a positive, finite size a page
/// can be rendered at.
fn glass_scale(scale: f32) -> Option<u32> {
    (scale.is_finite() && scale > 0.0).then_some((scale * 1000.0) as u32).filter(|k| *k > 0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_sheet_is_rendered_only_at_a_positive_finite_scale() {
        assert_eq!(super::glass_scale(1.5), Some(1500));
        for bad in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e-6] {
            assert_eq!(super::glass_scale(bad), None, "{bad}");
        }
    }
}
