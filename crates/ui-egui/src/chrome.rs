//! Window composition: the shell's title bar, mode bar, view rail, dock and page area.

use craft::behavior::{Cursor, CursorIcon, CursorPriority, IconId};
use craft::keymap::CommandRef;
use craft::menu::ThemeChoice;
use craft::theme::{ModeChoice, Variant};
use craft::ui::buttons::{Button, IconButton};
use craft::ui::contract::{Bind, Outcome as _, Props as _, Show as _, ShowContainer as _};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::popover::DropVeil;
use craft::ui::runtime::env::WindowKey;
use craft::ui::runtime::windows::{WindowHit, WindowHost};
use craft::ui::runtime::{cursor, pointer};
use craft::ui::shell::{AppShell, Slot, TitleBar};
use craft::ui::style::SurfaceKind;

use crate::panes::Place;
use crate::{PdfCraftApp, side_panels};

pub(crate) mod doc_tabs;
mod mode_bar;
pub(crate) mod view_rail;

pub(crate) const HOME_ICON: &str = "home";

/// Compose the window: title bar, mode bar, view rail and the dock, whose document panel holds the
/// pages.
///
/// The shell carries out every screen-mode change; the mode it ends the pass with goes back to the
/// app, which does the presentation work in one place.
pub(crate) fn shell(app: &mut PdfCraftApp, ui: &mut egui::Ui) {
    // Production's dialogs end with their buttons: no close x in the title row.
    craft::ui::dialog::set_close_button(ui.ctx(), false);
    let hidden = app.hidden_interface();
    let modes_visible = !hidden.mode_bar(app.native_menu.is_some());
    let window_ui = !hidden.window_ui;
    let fallback_rail = window_ui && !app.rail_controls_top && side_panels::rail_anchor(app).is_none();
    // The view controls in a bar above the document (#5240): the bar is its own row, so it never covers the page.
    let controls_bar = window_ui && app.rail_controls_top && app.active_ids().is_some() && !app.full_screen_document();
    let out = AppShell::new(WindowKey::main())
        .toast_alignment(egui::Align2::CENTER_BOTTOM)
        .screen_mode(Bind::given(app.screen_mode))
        // A presentation shows the page and nothing else, so no reveal brings the bars back.
        .allow_reveal(false)
        // macOS with a right-to-left system language puts the traffic lights at the right: the title bar mirrors
        // with them, Home beside the lights and the tabs reading from the right (production 4448ee940).
        .title_follows_lights(true)
        .title_bar(|_| None, |ui, _, app: &mut PdfCraftApp| title_bar(app, ui))
        .top(Slot::new("modes").visible(modes_visible), |_| None, |ui, _, app: &mut PdfCraftApp| mode_bar::show(app, ui))
        .top(
            Slot::new("view-rail-top").visible(controls_bar),
            |_| None,
            |ui, _, app: &mut PdfCraftApp| {
                // A narrow window scrolls the row sideways, so every control stays reachable.
                egui::ScrollArea::horizontal().id_salt("view-rail-top").auto_shrink([false, true]).show(ui, |ui| {
                    ui.horizontal(|ui| view_rail::show_top(app, ui));
                });
            },
        )
        .start(
            Slot::new("view-rail-start").visible(fallback_rail && app.rail_side == craft::behavior::DockSide::Start),
            |_| None,
            |ui, _, app: &mut PdfCraftApp| view_rail::show(app, ui, ui.available_height()),
        )
        .end(
            Slot::new("view-rail").visible(fallback_rail && app.rail_side == craft::behavior::DockSide::End),
            |_| None,
            |ui, _, app: &mut PdfCraftApp| view_rail::show(app, ui, ui.available_height()),
        )
        .body(|ui, _, app: &mut PdfCraftApp| window_body(app, ui))
        .show(ui, app);
    // PLAN: assumed `set_screen_mode(&mut self, ScreenMode)` (pdf-shell-w8)
    app.set_screen_mode(out.screen_mode);
}

/// The dock, under the veil that shows files held over the window. Files dropped on the window open as
/// documents; the Combine files tab takes its own through its veil.
fn window_body(app: &mut PdfCraftApp, ui: &mut egui::Ui) {
    let mut dropped = None;
    let pages = app.dock.layout().panel_state(&side_panels::PanelId::Pages) == craft::behavior::dock::PanelState::Front
        && !app.modal_open()
        && !app.palette_open
        && !app.full_screen_document()
        && !app.hidden_interface().window_ui
        && !(app.mode == crate::Mode::AllTools && app.all_tools_full);
    let positional = app.active_ids().is_some_and(|(index, id)| {
        app.session.get(id).is_some_and(|doc| {
            doc.allows_assembly() && app.views.get(index).is_some_and(|view| view.organize || (pages && doc.read_only_reason.is_none()))
        })
    });
    crate::claude::panel::side(app, ui);
    // The dock gets the room the panel left as a ui of its own: it sizes itself by the whole ui, which the panel has
    // already grown to its own full height.
    let room = ui.available_rect_before_wrap();
    ui.scope_builder(egui::UiBuilder::new().max_rect(room), |ui| {
        let veil = DropVeil::new(tl!("Drop to open the files"));
        // Pages thumbnails need a position too, before the window fallback can open the files.
        let veil = if positional { veil.positional() } else { veil };
        let _ = veil.show_with_files(ui, |ui, files| {
            if let Some(files) = files {
                dropped = Some(files.files.clone());
            }
            side_panels::dock(app, ui);
        });
    });
    if let Some(files) = dropped
        && !app.combine_showing()
    {
        // While the page grid shows, it takes files dropped anywhere in the window: one let go off the grid goes
        // in after the last page, as there is no gap under the pointer to say where.
        let grid = app.active_ids().filter(|(_, id)| app.session.get(*id).is_some_and(|doc| doc.allows_assembly())).map(|(index, _)| index);
        match grid.and_then(|index| app.views.get_mut(index)).filter(|view| view.organize) {
            Some(view) => view.dropped_files = Some((usize::MAX, files)),
            None => {
                let ctx = ui.ctx().clone();
                app.open_dropped(&ctx, files);
            }
        }
    }
}

/// The title bar: Home, the document tabs and Open, then the community, shortcuts, theme and
/// Preferences buttons. The window's caption buttons are the bar's own.
fn title_bar(app: &mut PdfCraftApp, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    let (theme_icon, theme_label) = match app.theme_preference {
        ModeChoice::System => ("monitor", tl!("Use system setting")),
        ModeChoice::Light => ("sun", tl!("Light gray")),
        ModeChoice::Dark => ("moon", tl!("Dark gray")),
    };
    // The button names the choice it shows; a click steps to the next one.
    let theme_label = format!("{}: {theme_label}", tl!("Display theme"));
    let embedded = app.embedded;
    // The title bar sits a step darker than the menu and tool bars, so the shown tab, on the panel surface,
    // stands out from the rest and joins the bars under it (#9111, #10264).
    let (claude_open, claude_clicked) = (app.claude.open, std::cell::Cell::new(false));
    let out = TitleBar::new()
        .surface(SurfaceKind::Background)
        .trailing(|ui, _| {
            // Always at hand, with or without a document: the Claude panel's switch.
            claude_clicked.set(crate::claude::panel::toggle_button(claude_open, ui));
            // One click to the community, from anywhere in the app (hidden in embedded mode, #2490).
            if !embedded {
                Button::command("help.discord")
                    .variant(Variant::GHOST)
                    .label("Discord")
                    .icon(IconId::new("messages-square"))
                    .tooltip(tl!("Join the ArtCraft Discord"))
                    .show(ui);
            }
            IconButton::command(IconId::new("circle-help"), "help.shortcuts").show(ui);
            let theme_button = IconButton::command(IconId::new(theme_icon), ThemeChoice::NextMode.command()).label(theme_label.clone()).show(ui);
            let opener = theme_button.response().clone();
            Menu::context(tl!("Appearance"), &opener).show(ui, |ui, _| {
                let appearance = CommandRef::with_params("app.preferences", serde_json::json!({ "tab": "appearance" }));
                MenuItem::command(appearance).label(tl!("Appearance settings…")).show(ui);
            });
            IconButton::command(IconId::new("settings"), "app.preferences").show(ui);
        })
        .show(ui, |ui, _| {
            let home = app.active.is_none() && !app.combine_showing();
            if IconButton::new(IconId::new(HOME_ICON)).label(tl!("Home")).selected(home).show(ui).clicked() {
                app.active = None;
                app.combine_tab.focused = false;
            }
            doc_tabs::strip(app, ui, Place::Main);
        })
        .output;
    if claude_clicked.get() {
        app.claude.open = !app.claude.open;
    }
    // The current pin can report the move cursor under controls. Reuse the platform hit regions,
    // which already exclude controls from the move band and identify the resize edges.
    if let Some(at) = pointer::with_pass_pointer(&ctx, |pass| pass.hover)
        && out.response.rect.contains(at)
        && let Some(regions) = WindowHost::of(&ctx).caption_regions(ctx.viewport_id())
        && !matches!(regions.hit(at), Some(WindowHit::Move | WindowHit::Resize(_)))
    {
        cursor::request(&ctx, Cursor::System(CursorIcon::Default), CursorPriority::Part);
    }
    if out.close_requested {
        app.request_quit(&ctx);
    }
}

/// What the rail shows under the page box: the page count, or, when the current page's label is
/// not its physical number (front matter numbered i, ii, …), its position as "3/180" (#2834).
fn page_position(current: usize, count: usize, label: &str) -> String {
    let number = current.saturating_add(1).to_string();
    if label.is_empty() || label == number || current >= count { count.to_string() } else { format!("{number}/{count}") }
}

#[cfg(test)]
mod page_position_tests {
    use super::page_position;

    #[test]
    fn position_shows_only_when_the_label_is_not_the_page_number() {
        assert_eq!(page_position(0, 180, "i"), "1/180");
        assert_eq!(page_position(2, 180, "1"), "3/180");
        assert_eq!(page_position(2, 180, "3"), "180");
        assert_eq!(page_position(2, 180, ""), "180");
        assert_eq!(page_position(0, 0, "i"), "0");
        assert_eq!(page_position(usize::MAX, 3, "x"), "3");
    }
}
