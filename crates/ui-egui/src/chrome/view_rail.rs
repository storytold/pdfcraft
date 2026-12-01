//! The view rail: the end slot's column of view controls (dock side, page display, rotation, fit, zoom, page
//! stepping, history and the page box) for the active document.

use craft::behavior::kurbo::Size;
use craft::behavior::{DockSide, IconId};
use craft::pages::PageDisplay;
use craft::theme::TypeRole;
use craft::ui::buttons::IconButton;
use craft::ui::contract::{Bind, PopupKind, Props as _, Show as _, ShowContainer as _, Trigger};
use craft::ui::display::Text;
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::runtime::{env::Env, focus};
use craft::ui::style::GlyphRole;
use craft::ui::text::{TextField, ZoomField, ZoomScale};
use egui::Ui;

use crate::PdfCraftApp;

/// Shows the rail's view cluster; nothing without an active document or a current page to view.
pub(crate) fn show(app: &mut PdfCraftApp, ui: &mut Ui) {
    // The fields, the page count and the buttons are of different widths: they share the rail's middle.
    ui.vertical_centered(|ui| controls(app, ui));
}

/// Paints `text` over the text of the page box at `rect`, on its middle: at the body size, or as large as fits.
fn page_box(ui: &Ui, rect: egui::Rect, text: &str) {
    let env = Env::of(ui);
    let tokens = &env.tokens;
    let color = |c: craft::theme::Rgba| egui::Color32::from_rgba_unmultiplied(c.0[0], c.0[1], c.0[2], c.0[3]);
    let inside = rect.shrink(tokens.stroke.thick);
    let ink = color(tokens.color.text.normal);
    let layout = |size: f32| ui.painter().layout_no_wrap(text.to_owned(), egui::FontId::proportional(size), ink);
    let full = layout(tokens.typography.body.size);
    let room = inside.width() - 2.0 * tokens.stroke.thick;
    let galley = if full.size().x > room { layout(tokens.typography.body.size * room / full.size().x) } else { full };
    ui.painter().rect_filled(inside, (tokens.shape.radius.control - tokens.stroke.thick).max(0.0), color(tokens.color.surface.sunken));
    ui.painter().galley(inside.center() - galley.size() / 2.0, galley, ink);
}

/// A view control drawn as the panels' icons above it are.
fn rail_button(button: IconButton<'_>) -> IconButton<'_> {
    button.glyphs(GlyphRole::ToolRail)
}

fn controls(app: &mut PdfCraftApp, ui: &mut Ui) {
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

    let env = Env::of(ui);
    let group_gap = env.tokens.space.gap.inline;
    let field_height = env.tokens.size.control.md;
    // The fields keep clear of the rail's edges.
    let most = (ui.available_width() - 2.0 * env.tokens.space.gap.tight).max(field_height);
    // Taken once, in the pass that shows the field, also while the field is not focused.
    let reselect = std::mem::take(&mut view.page_input_reselect);
    let input_id = view.page_input_id();
    let (field_rect, _) = ui.allocate_exact_size(egui::vec2(most, field_height), egui::Sense::hover());
    // Out of range (an empty document) reads "Page 0 of 0", never past the end.
    let shown = if current < page_count { current + 1 } else { page_count };
    let of = crate::i18n::fmt(crate::i18n::t("Page {p} of {n}"), &[("p", &shown.to_string()), ("n", &page_count.to_string())]);
    let edit = TextField::new("Current page", Bind::bound(&mut view.page_input))
        .id(input_id)
        .select_on_focus()
        .select_all(reselect)
        .submits()
        .tooltip(of)
        .show_at(ui, field_rect);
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
    let (in_box, under) = super::page_position(current, page_count, label);
    // While it is not being typed in, the box reads the page and the page count on its middle.
    if !focus::is_focused(ui.ctx(), edit.response.id) {
        page_box(ui, field_rect, &in_box);
    }
    if let Some(position) = under {
        Text::new(position).role(TypeRole::Caption).show(ui);
    }

    rail_button(IconButton::command(IconId::new("chevron_left"), "view.previous_view")).show(ui);
    rail_button(IconButton::command(IconId::new("chevron_right"), "view.next_view")).show(ui);
    rail_button(IconButton::command(IconId::new("chevron_up"), "view.previous_page")).show(ui);
    rail_button(IconButton::command(IconId::new("chevron_down"), "view.next_page")).show(ui);

    ui.add_space(group_gap);
    let (zoom_rect, _) = ui.allocate_exact_size(egui::vec2(most, field_height), egui::Sense::hover());
    // The rail has room for whole percents; the view keeps its exact zoom until a typed one replaces it.
    let shown = view.canvas_view().map(|mut canvas| {
        canvas.zoom = (canvas.zoom * 100.0).round().max(1.0) / 100.0;
        canvas
    });
    let field = ZoomField::new("Zoom", shown, page_size).scale(ZoomScale::Points).show_at(ui, zoom_rect);
    if let Some(edited) = field.view.committed() {
        view.apply_canvas_view(edited);
    }

    rail_button(IconButton::command(IconId::new("zoom_in"), "view.zoom.in")).show(ui);
    rail_button(IconButton::command(IconId::new("zoom_out"), "view.zoom.out")).show(ui);
    IconButton::command(IconId::new("maximize_2"), "view.fit_toggle").show(ui);
    rail_button(IconButton::command(IconId::new("rotate_cw"), "view.rotate.cw")).show(ui);

    // The rows' marks come from the commands' checked state (the catalog), not from here.
    let display_icon = if view.view.display == PageDisplay::Single { "file-text" } else { "columns-2" };
    let display = rail_button(IconButton::new(IconId::new(display_icon))).label("Page display").popup(PopupKind::Menu).show(ui);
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

    if rail_on_right {
        rail_button(IconButton::command(IconId::new("panel_left"), "view.rail.left")).show(ui);
    } else {
        rail_button(IconButton::command(IconId::new("panel_right"), "view.rail.right")).show(ui);
    }
    // The rail's last button stands clear of the window's edge, as its first does.
    ui.add_space(group_gap);
}
