//! View ▸ Show/Hide ▸ Rulers (`view.rulers`): craft's `PageViewRulers` along the top and left of the page view.
//!
//! The page view leaves the strips free (`PageView::rulers`) and the rulers are shown over its body's rect, last, so
//! they paint over a page scrolled under them. They count from the top-left corner of the page under the pointer, else
//! the current page, in the page's displayed orientation; in Two Page view a page counts out from the spread's spine.
//! The ticks and labels are the framework's, in the Preferences ▸ Units unit, and the rulers' menu (a secondary click
//! on a ruler, or a click on the corner) changes that unit.

use craft::pages::PageDisplay;
use craft::pages::ui::{PageBody, PageViewRulers};
use craft::text::ui::DocUnit;
use craft::ui::contract::Show as _;
use craft::ui::runtime::env::UnitKind;

use crate::dialogs::pageboxes::unit_kind;
use crate::units::Unit;

/// What the rulers read in a pass.
#[derive(Clone, Copy, Debug)]
pub(super) struct RulerCx {
    /// The measurement unit (Preferences ▸ Units).
    pub unit: Unit,
    /// The view's current page.
    pub current: usize,
    /// The view's page display: Two Page counts a spread out from its spine.
    pub display: PageDisplay,
}

/// The app's length unit of a unit the rulers' menu offers.
pub(super) fn unit_of(kind: UnitKind) -> Option<Unit> {
    Unit::ALL.into_iter().find(|unit| unit_kind(*unit) == kind)
}

/// Shows the rulers over the page view's body; returns the unit picked from their menu.
pub(super) fn show(ui: &mut egui::Ui, body: &PageBody<'_>, cx: RulerCx) -> Option<UnitKind> {
    // The menu offers the app's length units, in the order Preferences lists them.
    let units = Unit::ALL.map(unit_kind);
    let out = PageViewRulers::new(tl!("Rulers"), body.pages)
        .unit(DocUnit::new(unit_kind(cx.unit), UnitKind::POINTS_PER_INCH))
        .current(cx.current)
        .spreads(cx.display == PageDisplay::TwoUp)
        .units(&units)
        .show_at(ui, body.rect);
    out.unit_picked
}

/// The view inside the rulers' strips of a page view shown at `rect`: where the page view lays its pages out.
pub(super) fn inset(ui: &egui::Ui, rect: egui::Rect) -> egui::Rect {
    let (top, left, _) = craft::ui::canvas::Rulers::strips(ui, rect);
    egui::Rect::from_min_max(egui::pos2(left.max.x.min(rect.max.x), top.max.y.min(rect.max.y)), rect.max)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A unit picked from the menu maps back to the app unit it was offered for; no other unit does.
    #[test]
    fn a_picked_unit_is_the_app_unit_offered() {
        for unit in Unit::ALL {
            assert_eq!(unit_of(unit_kind(unit)), Some(unit));
        }
        assert_eq!(unit_of(UnitKind::Picas), None);
    }
}
