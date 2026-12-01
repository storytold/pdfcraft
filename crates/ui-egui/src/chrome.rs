//! Window composition: the shell's title bar, mode bar, view rail, dock and page area.

use craft::behavior::IconId;
use craft::keymap::CommandRef;
use craft::menu::ThemeChoice;
use craft::theme::ModeChoice;
use craft::ui::buttons::{Button, IconButton};
use craft::ui::contract::{Bind, Outcome as _, Props as _, Show as _, ShowContainer as _};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::popover::DropVeil;
use craft::ui::runtime::env::{Env, WindowKey};
use craft::ui::shell::{AppShell, Slot, TitleBar};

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
    let fallback_rail = window_ui && side_panels::rail_anchor(app).is_none();
    let out = AppShell::new(WindowKey::main())
        .toast_alignment(egui::Align2::CENTER_BOTTOM)
        .screen_mode(Bind::given(app.screen_mode))
        // A presentation shows the page and nothing else, so no reveal brings the bars back.
        .allow_reveal(false)
        // macOS with a right-to-left system language puts the traffic lights at the right: the title bar mirrors
        // with them, Home beside the lights and the tabs reading from the right (production 4448ee940).
        .title_follows_lights(true)
        .title_bar(|ui, _, app: &mut PdfCraftApp| title_bar(app, ui))
        .top(Slot::new("modes").visible(modes_visible), |ui, _, app: &mut PdfCraftApp| mode_bar::show(app, ui))
        .start(
            Slot::new("view-rail-start").visible(fallback_rail && app.rail_side == craft::behavior::DockSide::Start),
            |ui, _, app: &mut PdfCraftApp| view_rail::show(app, ui),
        )
        .end(Slot::new("view-rail").visible(fallback_rail && app.rail_side == craft::behavior::DockSide::End), |ui, _, app: &mut PdfCraftApp| {
            view_rail::show(app, ui)
        })
        .body(|ui, _, app: &mut PdfCraftApp| window_body(app, ui))
        .show(ui, app);
    // PLAN: assumed `set_screen_mode(&mut self, ScreenMode)` (pdf-shell-w8)
    app.set_screen_mode(out.screen_mode);
}

/// The dock, under the veil that shows files held over the window. Files dropped on the window open as
/// documents; the Combine files tab takes its own through its veil.
fn window_body(app: &mut PdfCraftApp, ui: &mut egui::Ui) {
    let mut dropped = None;
    let organize = app.active_ids().is_some_and(|(index, id)| {
        app.session.get(id).is_some_and(|doc| doc.allows_assembly()) && app.views.get(index).is_some_and(|view| view.organize)
    });
    let veil = DropVeil::new(tl!("Drop to open the files"));
    let veil = if organize { veil.positional() } else { veil };
    let _ = veil.show_with_files(ui, |ui, files| {
        if let Some(files) = files {
            dropped = Some(files.files.clone());
        }
        side_panels::dock(app, ui);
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
    let out = TitleBar::new()
        .trailing(|ui, _| {
            Button::command("help.discord").label("Discord").icon(IconId::new("messages-square")).tooltip(tl!("Join the ArtCraft Discord")).show(ui);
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
            // Home's icon starts on the edge the panels under it start on, where the bar begins there.
            let env = Env::of(ui);
            let (start, edge) =
                (ui.cursor().left(), env.tokens.space.pad.regular - (env.tokens.size.control.md - env.tokens.size.icon.glyph_md) / 2.0);
            if !env.direction.is_rtl() && start < 2.0 * env.tokens.space.pad.regular {
                ui.add_space(edge - start);
            }
            let home = IconButton::new(IconId::new(HOME_ICON)).label(tl!("Home")).selected(home).show(ui);
            if home.clicked() {
                app.active = None;
                app.combine_tab.focused = false;
            }
            // The strip is as tall as the bar: it stands on the buttons' line, where the bar's row would lay a part as
            // tall as itself a gap lower.
            let line = home.response().rect.center().y;
            let height = env.tokens.size.bar.tab;
            let room = ui.available_rect_before_wrap();
            let room = egui::Rect::from_x_y_ranges(room.x_range(), line - height / 2.0..=line + height / 2.0);
            ui.scope_builder(egui::UiBuilder::new().max_rect(room).layout(*ui.layout()), |ui| doc_tabs::strip(app, ui, Place::Main));
        })
        .output;
    if out.close_requested {
        app.request_quit(&ctx);
    }
}

/// What the rail's page box shows, and what stands under it: the page's number and the page count, "3/180", and
/// nothing; or, when the current page's label is not its physical number (front matter numbered i, ii, …), the label
/// and the position as "3/180" (#2834). Out of range (an empty document) it reads the last page, never past the end.
fn page_position(current: usize, count: usize, label: &str) -> (String, Option<String>) {
    let number = if current < count { current + 1 } else { count };
    let position = format!("{number}/{count}");
    if label.is_empty() || label == number.to_string() || current >= count { (position, None) } else { (label.to_owned(), Some(position)) }
}

#[cfg(test)]
mod page_position_tests {
    use super::page_position;

    #[test]
    fn position_stands_under_the_box_only_when_the_label_is_not_the_page_number() {
        let in_box = |text: &str| (text.to_owned(), None);
        assert_eq!(page_position(0, 180, "i"), ("i".to_owned(), Some("1/180".to_owned())));
        assert_eq!(page_position(2, 180, "1"), ("1".to_owned(), Some("3/180".to_owned())));
        assert_eq!(page_position(2, 180, "3"), in_box("3/180"));
        assert_eq!(page_position(2, 180, ""), in_box("3/180"));
        assert_eq!(page_position(0, 0, "i"), in_box("0/0"));
        assert_eq!(page_position(usize::MAX, 3, "x"), in_box("3/3"));
    }
}
