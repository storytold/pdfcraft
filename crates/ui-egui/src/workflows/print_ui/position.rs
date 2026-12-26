//! The Print dialog's Move on paper rows (Size tab): how far the page shown in the preview moves
//! from where the sizing places it, the reset buttons, and which edges the paper then cuts off.
//! Moves are this print's only: they start empty each time the dialog opens.

use craft_ui::patterns::form_dialogs::{DialogFields, Param};
use craft_ui::runtime::env::Label;
use pdfcraft_engine::print::placement::{Axis, Cropped, MAX_SHIFT};

use super::body::{button_row, lbl, note, number, row_label, unit_kind};
use super::draft::PrintDraft;
use crate::units::Unit;

const MOVE_X: &str = "move_x";
const MOVE_Y: &str = "move_y";
/// The action of the button that puts the shown page back.
pub(super) const RESET: &str = "move.reset";
/// The action of the button that puts every page back.
pub(super) const RESET_ALL: &str = "move.reset_all";

/// The rows, shown on the Size tab while a page of the document is on the preview's sheet.
pub(super) fn params(d: &PrintDraft) -> Vec<Param> {
    let Some(page) = d.shown_page else { return Vec::new() };
    let units = d.units;
    let k = units.per_point();
    let range = (-MAX_SHIFT * k, MAX_SHIFT * k);
    let (kind, decimals, speed) = (unit_kind(units), units.decimals() as u32, units.speed());
    let at = d.positions.of(page);
    let tip = lbl(tl!("Moves the page shown in the preview on the paper, for this print only. A negative value moves it left or up."));
    let all = crate::i18n::fmt(tl!("Reset all ({count})"), &[("count", &d.positions.moved_count().to_string())]);
    let mut out = vec![
        number(MOVE_X, row_label(tl!("Move right:")), range, at.dx * k, speed, decimals, kind).tooltip(tip.clone()),
        number(MOVE_Y, row_label(tl!("Move down:")), range, at.dy * k, speed, decimals, kind).tooltip(tip),
        button_row(
            "move_buttons",
            Label::default(),
            vec![
                (RESET, lbl(tl!("Reset page")), d.positions.is_moved(page), Some(lbl(tl!("Put this page back where the sizing places it")))),
                (RESET_ALL, lbl(all), d.positions.any(), Some(lbl(tl!("Put every moved page back")))),
            ],
        ),
    ];
    if let Some(cut) = d.shown_cut.filter(|c| !c.fits()) {
        out.push(note("note.move_cut", cut_text(cut, units)));
    }
    out.into_iter().map(|p| p.visible_when("handling", "size")).collect()
}

/// "Cut off by the paper: 0.50 in at the right, 1.00 in at the bottom."
fn cut_text(cut: Cropped, units: Unit) -> String {
    let (k, dp) = (units.per_point(), units.decimals());
    let edges = [(cut.left, tl!("at the left")), (cut.right, tl!("at the right")), (cut.top, tl!("at the top")), (cut.bottom, tl!("at the bottom"))];
    let parts: Vec<String> = edges.iter().filter(|(v, _)| *v > 0.5).map(|(v, edge)| format!("{:.dp$} {} {edge}", v * k, units.label())).collect();
    crate::i18n::fmt(tl!("Cut off by the paper: {edges}."), &[("edges", &parts.join(", "))])
}

/// The shown page's values, for `fields_from_draft`.
pub(super) fn fields(d: &PrintDraft, f: &mut DialogFields) {
    let Some(page) = d.shown_page else { return };
    let k = d.units.per_point();
    let at = d.positions.of(page);
    f.set(MOVE_X, at.dx * k);
    f.set(MOVE_Y, at.dy * k);
}

/// The edited values onto the page that was shown when they were typed.
pub(super) fn apply(d: &mut PrintDraft, f: &DialogFields, edited: &[String]) {
    let Some(page) = d.shown_page else { return };
    let k = d.units.per_point();
    if !(k.is_finite() && k > 0.0) {
        return;
    }
    for (key, axis) in [(MOVE_X, Axis::Across), (MOVE_Y, Axis::Down)] {
        if edited.iter().any(|e| e == key)
            && let Some(v) = f.number(key).filter(|v| v.is_finite())
        {
            d.positions.set_axis(page, axis, (v / k).clamp(-MAX_SHIFT, MAX_SHIFT));
        }
    }
}

/// A Reset button's press; false for any other action.
pub(super) fn action(d: &mut PrintDraft, action: &str) -> bool {
    match action {
        RESET => {
            if let Some(page) = d.shown_page {
                d.positions.reset(page);
            }
            true
        }
        RESET_ALL => {
            d.positions.reset_all();
            true
        }
        _ => false,
    }
}
