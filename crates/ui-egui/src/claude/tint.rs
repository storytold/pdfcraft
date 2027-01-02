//! The tint the panel lays over the text and areas of comments, drawn by PdfCraft only: nothing is written into a PDF.

use craft::pages::ui::PageBody;

use crate::canvas::PageXform;

/// A shape to tint on a page, in the page's view space (points, before the view's rotation).
#[derive(Clone, Debug, PartialEq)]
pub enum Tint {
    /// Text quadrilaterals as `Text` chips keep them: four corners (x, y), the first two the top edge.
    Quads(Vec<[f64; 8]>),
    /// A rectangle (left, top, right, bottom).
    Rect([f32; 4]),
}

/// Paints `tints` (page, shape) on the pages of `body`, in the theme's selection colour at about 25% alpha.
pub fn paint_tint(ui: &egui::Ui, body: &PageBody<'_>, rotation: u16, sizes: &[(f32, f32)], tints: &[(usize, Tint)]) {
    if tints.is_empty() {
        return;
    }
    let base = ui.visuals().selection.bg_fill;
    let fill = egui::Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 64);
    let painter = ui.painter().with_clip_rect(body.rect);
    for (page, tint) in tints {
        let Some(placed) = body.pages.iter().find(|p| p.page == *page) else { continue };
        let Some(size) = sizes.get(*page).copied() else { continue };
        let xf = PageXform::of(placed, rotation, size);
        match tint {
            Tint::Rect(r) => {
                painter.rect_filled(xf.view_rect(*r), 0.0, fill);
            }
            Tint::Quads(quads) => {
                for q in quads {
                    let at = |i: usize| xf.norm_to_screen(q[i] as f32 / xf.pw, q[i + 1] as f32 / xf.ph);
                    // The corners come top-left, top-right, bottom-left, bottom-right.
                    painter.add(egui::Shape::convex_polygon(vec![at(0), at(2), at(6), at(4)], fill, egui::Stroke::NONE));
                }
            }
        }
    }
}
