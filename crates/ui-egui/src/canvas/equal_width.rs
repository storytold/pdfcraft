//! Equal page widths change layout coordinates only. Render jobs still read the PDF and
//! the page tools still measure annotations, glyphs and destinations in physical page points.

use super::{DocInfo, DocView, PageBody, PlacedPage};

pub(super) fn widest_axes(info: &DocInfo) -> [f64; 2] {
    info.pages.iter().fold([0.0, 0.0], |[w, h], p| [w.max(f64::from(p.width)), h.max(f64::from(p.height))])
}

pub(super) fn width_scale(reference: Option<f64>, width: f64) -> f64 {
    reference.filter(|w| w.is_finite() && *w > 0.0 && width.is_finite() && width > 0.0).map_or(1.0, |w| w / width)
}

impl DocView {
    pub(super) fn reference_width(&self) -> Option<f64> {
        self.equal_page_widths.then_some(self.widest_axes[usize::from(self.view.rotation % 180 == 90)])
    }

    pub(super) fn page_layout_scale(&self, page: usize) -> f64 {
        let Some(&(w, h)) = self.page_sizes.get(page) else { return 1.0 };
        width_scale(self.reference_width(), f64::from(if self.view.rotation % 180 == 90 { h } else { w }))
    }

    pub(crate) fn set_equal_page_widths(&mut self, equal: bool) {
        if self.equal_page_widths != equal {
            self.equal_page_widths = equal;
            self.go_to_reading_position();
        }
    }
}

/// The framework lays out normalized pages. Its scale is per layout point. Give the app's
/// callbacks a scale per actual page point so their screen-to-page and page-to-screen agree.
pub(super) fn physical_scales(pages: &mut [PlacedPage], sizes: &[(f32, f32)], rotation: u16, reference: f64) {
    for page in pages {
        if let Some(&(w, h)) = sizes.get(page.page) {
            page.scale *= width_scale(Some(reference), f64::from(if rotation % 180 == 90 { h } else { w }));
        }
    }
}

pub(super) fn with_physical_scales<T>(
    body: &PageBody<'_>,
    sizes: &[(f32, f32)],
    rotation: u16,
    reference: Option<f64>,
    show: impl FnOnce(&PageBody<'_>) -> T,
) -> T {
    let Some(width) = reference else { return show(body) };
    let mut pages = body.pages.to_vec();
    physical_scales(&mut pages, sizes, rotation, width);
    let mut physical = *body;
    physical.pages = &pages;
    show(&physical)
}
