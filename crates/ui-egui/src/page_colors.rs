//! What is drawn live over a page, such as a paragraph being edited or a stroke being drawn, in the
//! colours the page's raster shows (dark PDF pages or a reading preset).

use std::sync::Arc;

use egui::Color32;
use pdfcraft_render::{DarkImages, DarkPalette, ReadingColors};

/// The dark-page palettes with their names in settings and tools and their labels.
pub(crate) fn palettes<'a>() -> Vec<(DarkPalette, &'static str, &'a str)> {
    vec![
        (DarkPalette::Soft, DarkPalette::Soft.name(), tl!("Soft dark")),
        (DarkPalette::Black, DarkPalette::Black.name(), tl!("Black")),
        (DarkPalette::Sepia, DarkPalette::Sepia.name(), tl!("Sepia")),
    ]
}

/// What dark pages do with images, with their names in settings and tools and their labels.
pub(crate) fn images<'a>() -> Vec<(DarkImages, &'static str, &'a str)> {
    vec![
        (DarkImages::KeepOpaque, DarkImages::KeepOpaque.name(), tl!("Keep opaque images")),
        (DarkImages::KeepAll, DarkImages::KeepAll.name(), tl!("Keep all images")),
        (DarkImages::Recolour, DarkImages::Recolour.name(), tl!("Recolour images")),
    ]
}

/// The colour the page's white is shown in.
pub(crate) fn paper(colors: ReadingColors) -> Color32 {
    colors.params.map_or(Color32::WHITE, |p| {
        let [r, g, b] = p.background;
        Color32::from_rgb(r, g, b)
    })
}

/// `color` as the page shows line art and fills.
pub(crate) fn line_art(colors: ReadingColors, color: Color32) -> Color32 {
    mapped(color, |rgba| colors.map_line_art(rgba))
}

/// `color` as the page shows text.
pub(crate) fn text(colors: ReadingColors, color: Color32) -> Color32 {
    mapped(color, |rgba| colors.map_text(rgba))
}

fn mapped(color: Color32, map: impl Fn([u8; 4]) -> [u8; 4]) -> Color32 {
    let [r, g, b, a] = map(color.to_srgba_unmultiplied());
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// Laid-out text with each run's colour as the page shows text.
pub(crate) fn galley(colors: ReadingColors, galley: Arc<egui::Galley>) -> Arc<egui::Galley> {
    if colors.params.is_none() {
        return galley;
    }
    let mut galley = Arc::unwrap_or_clone(galley);
    for placed in &mut galley.rows {
        for vertex in &mut Arc::make_mut(&mut placed.row).visuals.mesh.vertices {
            // The placeholder takes the colour the galley is painted with.
            if vertex.color != Color32::PLACEHOLDER {
                vertex.color = text(colors, vertex.color);
            }
        }
    }
    Arc::new(galley)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdfcraft_render::DarkPages;

    #[test]
    fn live_text_and_paper_take_the_dark_pages_colours() {
        let colors = DarkPages { palette: DarkPalette::Sepia, images: DarkImages::KeepOpaque }.reading_colors();
        let ctx = egui::Context::default();
        let mut inks = Vec::new();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let plain = ui.ctx().fonts_mut(|f| f.layout_no_wrap("Text".into(), egui::FontId::default(), Color32::BLACK));
            for laid in [galley(ReadingColors::default(), Arc::clone(&plain)), galley(colors, plain)] {
                inks.push(laid.rows[0].row.visuals.mesh.vertices[0].color);
            }
        });
        out.textures_delta.clear();
        assert_eq!(inks[0], Color32::BLACK, "light pages are left alone");
        assert_eq!(inks[1].to_array()[..3], DarkPalette::Sepia.ink());
        assert_eq!(line_art(colors, Color32::WHITE), paper(colors));
        assert_eq!(paper(ReadingColors::default()), Color32::WHITE);
    }
}
