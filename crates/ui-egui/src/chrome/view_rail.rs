//! The view rail: the end slot's column of view controls (dock side, page display, rotation, fit, zoom, page
//! stepping, history and the page box) for the active document.

use craft::behavior::kurbo::Size;
use craft::behavior::{DockSide, IconId};
use craft::pages::PageDisplay;
use craft::theme::TypeRole;
use craft::ui::buttons::{IconButton, ToggleButton};
use craft::ui::contract::{Bind, PopupKind, Props as _, Show as _, ShowContainer as _, Trigger};
use craft::ui::display::Text;
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::runtime::{env::Env, focus};
use craft::ui::text::{TextField, ZoomField, ZoomScale};
use egui::Ui;

use crate::PdfCraftApp;

/// Shows the rail's view cluster in its column; nothing without an active document or a current page to view, and
/// nothing while the controls sit in the bar above the document (#5240).
pub(crate) fn show(app: &mut PdfCraftApp, ui: &mut Ui) {
    if !app.rail_controls_top {
        ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| controls(app, ui, Rail::Side));
    }
}

/// Shows the same controls in a row, for the bar above the document.
pub(crate) fn show_top(app: &mut PdfCraftApp, ui: &mut Ui) {
    controls(app, ui, Rail::Top);
}

/// Shows the same controls in a row, for F11's floating tool: the top bar's row without its
/// "controls in rail" opener, which makes no sense over a clean full screen.
pub(crate) fn show_floating(app: &mut PdfCraftApp, ui: &mut Ui) {
    controls(app, ui, Rail::Floating);
}

/// Where the rail's controls stand: its own column, the bar above the document, or F11's
/// floating tool (the bar's row, minus the opener that sends them back to the column).
#[derive(Clone, Copy, PartialEq)]
enum Rail {
    Side,
    Top,
    Floating,
}

fn controls(app: &mut PdfCraftApp, ui: &mut Ui, rail: Rail) {
    let top = rail != Rail::Side;
    let Some((index, id)) = app.active_ids() else { return };
    let Some(doc) = app.session.get(id) else { return };
    let page_count = doc.info.pages.len();
    let labels: Vec<String> = doc.info.pages.iter().map(|p| p.label.clone()).collect();
    let rail_on_right = app.rail_side == DockSide::End;
    let Some(view) = app.views.get_mut(index) else { return };
    let current = view.current();
    // Without a current page there is nothing to view or zoom.
    let Some(page) = doc.info.pages.get(current) else { return };
    let page_size = Size::new(f64::from(page.width.max(1.0)), f64::from(page.height.max(1.0)));

    if rail == Rail::Top {
        // Keep the way back in the visible start of the row even at a narrow window width.
        let icon = if rail_on_right { "panel_right" } else { "panel_left" };
        IconButton::command(IconId::new(icon), "view.rail.in_rail").show(ui);
    }

    // The page and zoom boxes size to their text, plus the field padding: a one-digit page or a
    // two-figure zoom no longer stretches to the rail's whole width, and a long number (a
    // four-digit page, a three-figure percent) is never clipped by a box sized for a short one.
    // Both stay at control height; the breathing room is in the width, not a taller box.
    let (field_size, caption_size, text_size, field_pad) = {
        let env = Env::of(ui);
        let text_size = env.tokens.typography.label.size.max(env.tokens.typography.body.size);
        let pad = 2.0 * env.tokens.space.pad.regular;
        let min_width = env.tokens.size.control.md;
        let count_text = page_count.to_string();
        let label_text = labels.get(current).map_or("", String::as_str);
        let widest = [label_text, count_text.as_str()].iter().map(|text| text_width(ui, text, text_size)).fold(0.0_f32, f32::max);
        let room = if top { f32::INFINITY } else { ui.available_width().max(min_width) };
        let width = (widest + pad).clamp(min_width, room);
        (egui::vec2(width, env.tokens.size.control.md), env.tokens.typography.caption.size, text_size, pad)
    };
    // Taken once, in the pass that shows the field, also while the field is not focused.
    let reselect = std::mem::take(&mut view.page_input_reselect);
    let input_id = view.page_input_id();
    let (field_rect, _) = ui.allocate_exact_size(field_size, egui::Sense::hover());
    let focus_page = ui.ctx().data_mut(|data| data.remove_temp::<bool>(input_id.with("rail-placement-focus"))).unwrap_or_default();
    let page_field =
        TextField::new("Current page", Bind::bound(&mut view.page_input)).id(input_id).centred().select_on_focus().select_all(reselect).submits();
    let page_field = if focus_page { page_field.request_focus(focus::FocusRequest::Take) } else { page_field };
    let edit = page_field.show_at(ui, field_rect);
    if !edit.events.is_empty() {
        view.page_input_draft = true;
    }
    if edit.submitted {
        let typed = view.page_input.clone();
        view.go_to_typed(&typed, &labels);
        view.page_input_draft = false;
    }
    if edit.escaped {
        view.page_input_draft = false;
    }
    // Navigation updates the box, never text being typed into it: the field keeps the focus after Enter, and its
    // focus is on its text part, which counts as the field.
    if !(view.page_input_draft && focus::is_focused(ui.ctx(), edit.response.id)) {
        view.page_input_draft = false;
        view.page_input = view.current_page_label(labels.get(view.current()).map(String::as_str));
    }

    let label = labels.get(current).map_or("", String::as_str);
    // Out of range (an empty document) reads "Page 0 of 0", never past the end.
    let shown = if current < page_count { current + 1 } else { page_count };
    let of = crate::i18n::fmt(crate::i18n::t("Page {p} of {n}"), &[("p", &shown.to_string()), ("n", &page_count.to_string())]);
    let position = super::page_position(current, page_count, label);
    // "1488/1500" has no space to wrap at and is wider than the rail: it breaks after the slash instead.
    let one_line =
        ui.fonts_mut(|fonts| fonts.layout_no_wrap(position.clone(), egui::FontId::proportional(caption_size), egui::Color32::PLACEHOLDER).size().x);
    if top {
        Text::new(position).role(TypeRole::Caption).tooltip(of).show(ui);
    } else {
        let position = if one_line > ui.available_width() { position.replacen('/', "/\n", 1) } else { position };
        ui.vertical_centered(|ui| Text::new(position).role(TypeRole::Caption).tooltip(of).show(ui));
    }

    IconButton::command(IconId::new("chevron_left"), "view.previous_view").show(ui);
    IconButton::command(IconId::new("chevron_right"), "view.next_view").show(ui);
    IconButton::command(IconId::new("chevron_up"), "view.previous_page").show(ui);
    IconButton::command(IconId::new("chevron_down"), "view.next_page").show(ui);

    // The zoom box sizes to its percent text (with "100.0%" as the floor, so stepping across
    // 100% does not resize it), at control height: wide enough for "115.0%" with the field
    // padding around it, no wider than the number needs.
    let zoom_room = if top { f32::INFINITY } else { ui.available_width().max(field_size.x) };
    let zoom_widest = [format!("{:.1}%", view.view.zoom * 100.0), format!("{:.2}%", view.view.zoom * 100.0), "100.0%".to_string()]
        .iter()
        .map(|text| text_width(ui, text, text_size))
        .fold(0.0_f32, f32::max);
    let zoom_width = (zoom_widest + field_pad).clamp(field_size.x, zoom_room);
    let zoom_size = egui::vec2(zoom_width, field_size.y);
    let (zoom_rect, _) = ui.allocate_exact_size(zoom_size, egui::Sense::hover());
    let field = ZoomField::new("Zoom", view.canvas_view(), page_size).scale(ZoomScale::Points).show_at(ui, zoom_rect);
    if let Some(edited) = field.view.committed() {
        view.apply_canvas_view(edited);
    }

    IconButton::command(IconId::new("zoom_in"), "view.zoom.in").show(ui);
    IconButton::command(IconId::new("zoom_out"), "view.zoom.out").show(ui);
    ToggleButton::command("view.full_screen").icon(IconId::new("monitor")).icon_only().show(ui);
    IconButton::command(IconId::new("maximize_2"), "view.fit_toggle").label(crate::commands::control_label("view.fit_toggle")).show(ui);
    IconButton::command(IconId::new("rotate_cw"), "view.rotate.cw").show(ui);

    // The rows' marks come from the commands' checked state (the catalog), not from here.
    let display_icon = if view.view.display == PageDisplay::Single { "file-text" } else { "columns-2" };
    let display = IconButton::new(IconId::new(display_icon)).label("Page display").popup(PopupKind::Menu).show(ui);
    Menu::new("Page display").opened_by(&display.response, Trigger::Press).show(ui, |ui, _| {
        for command in [
            "view.layout.single",
            "view.layout.two_up",
            "view.continuous",
            "view.page_gaps",
            "view.layout.cover",
            "view.fit_width_scrolling",
            "view.fit_one_page",
            "view.zoom.actual_size",
            "view.zoom.page_level",
            "view.fit_visible",
            "view.read_mode",
            "view.full_screen",
        ] {
            MenuItem::command(command).show(ui);
        }
    });

    if !top {
        // Share one footer row so the additional action does not crowd the scrollable rail buttons.
        let (icon, side_command) = if rail_on_right { ("panel_left", "view.rail.left") } else { ("panel_right", "view.rail.right") };
        let row_height = Env::of(ui).tokens.size.control.md;
        let (row, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), row_height), egui::Sense::hover());
        let left = egui::Rect::from_min_max(row.min, egui::pos2(row.center().x, row.bottom()));
        let right = egui::Rect::from_min_max(egui::pos2(row.center().x, row.top()), row.max);
        IconButton::command(IconId::new(icon), side_command).show_at(ui, left);
        IconButton::command(IconId::new("rows-3"), "view.rail.top").show_at(ui, right);
    }
}

/// The width `text` takes at `size`, for sizing a field box to its number.
fn text_width(ui: &mut Ui, text: &str, size: f32) -> f32 {
    ui.fonts_mut(|fonts| fonts.layout_no_wrap(text.to_string(), egui::FontId::proportional(size), egui::Color32::PLACEHOLDER).size().x)
}
