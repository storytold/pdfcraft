//! The rail along the right edge: the panels, and the controls of the view.

use cpui::{ButtonVariant, IconName, Side, Style, Ui};

use crate::app::Shell;
use crate::panels::Panel;
use crate::text::tr;
use crate::view::{Layout, MIN_ZOOM, ZoomMode};

/// How wide the rail is, in logical pixels: enough for the zoom percentage it shows.
const WIDTH: f32 = 56.0;
/// The size of a square control in the rail, in logical pixels.
const TILE: f32 = 32.0;
/// The height of the page box, in logical pixels.
const PILL: f32 = 20.0;
/// The zoom levels the percentage's menu offers, as a fraction of the page's real size.
const ZOOM_LEVELS: [f32; 3] = [0.5, 1.0, 2.0];

/// What the zoom menu asked for: one of the modes, or a level of its own.
enum ZoomChoice {
    Mode(ZoomMode),
    Level(f32),
}

/// The rail: one icon per panel, then the page counter and the view's controls.
pub fn rail(shell: &mut Shell, ui: &mut Ui<'_>) {
    if shell.chrome_hidden {
        return;
    }
    let theme = ui.theme();
    ui.row().h_fill().children(|ui| {
        // A border goes round every side in cpui, so the rail's left edge is a rule of its own.
        ui.vertical_separator();
        let column = Style::column().w(WIDTH).h_fill().py(8.0).gap(2.0).items_center().bg(theme.surface);
        ui.container(column).children(|ui| {
            for panel in Panel::ALL {
                panel_button(shell, ui, panel);
            }
            ui.spacer();
            view_controls(shell, ui);
        });
    });
}

/// The icon that stands for `panel`, and the panel's name in English.
fn look(panel: Panel) -> (IconName, &'static str) {
    match panel {
        Panel::Pages => (IconName::Files, "Pages"),
        Panel::Bookmarks => (IconName::Bookmark, "Bookmarks"),
        Panel::Search => (IconName::Search, "Search"),
        Panel::Comments => (IconName::MessageCircle, "Comments"),
        Panel::Fields => (IconName::SymbolField, "Fields"),
        Panel::Layers => (IconName::Layers, "Layers"),
        Panel::Attachments => (IconName::Paperclip, "Attachments"),
        Panel::Signatures => (IconName::ShieldCheck, "Signatures"),
        Panel::Properties => (IconName::Info, "Properties"),
    }
}

/// One panel's square: its icon, its name as a tooltip, and the look of the panel being shown.
fn panel_button(shell: &mut Shell, ui: &mut Ui<'_>, panel: Panel) {
    let (icon, name) = look(panel);
    // The theme's pale blue is the place a chosen control keeps; it tints the icon as well.
    let variant = if shell.panel == Some(panel) { ButtonVariant::Secondary } else { ButtonVariant::Ghost };
    if ui.button(tr(name)).icon(icon).icon_only().variant(variant).tooltip(tr(name)).clicked() {
        shell.toggle_panel(panel);
    }
}

/// The page the view is on, then the controls that move it and zoom it.
fn view_controls(shell: &mut Shell, ui: &mut Ui<'_>) {
    let pages = shell.active_doc().map_or(0, |doc| doc.info.pages.len());
    let page = shell.active_tab().map_or(0, |tab| tab.view.page);
    let zoom = shell.active_tab().map_or(1.0, |tab| tab.view.zoom);
    let open = pages > 0;
    let shown = if open { (page.min(pages - 1) + 1).to_string() } else { "\u{2013}".to_string() };
    page_pill(ui, shown);

    if square(ui, IconName::ChevronUp, "Previous page", open) {
        shell.step_page(false);
    }
    if square(ui, IconName::ChevronDown, "Next page", open) {
        shell.step_page(true);
    }
    match zoom_menu(ui, zoom, open) {
        Some(ZoomChoice::Mode(mode)) => shell.zoom_mode(mode),
        Some(ZoomChoice::Level(level)) => zoom_to(shell, level),
        None => {}
    }
    if square(ui, IconName::ZoomOut, "Zoom out", open) {
        shell.zoom_step(true);
    }
    if square(ui, IconName::ZoomIn, "Zoom in", open) {
        shell.zoom_step(false);
    }
    if square(ui, IconName::SingleColumn, "Single page", open) {
        shell.set_layout(Layout::Single);
    }
    if square(ui, IconName::SplitView, "Continuous scrolling", open) {
        shell.set_layout(Layout::Continuous);
    }
    if square(ui, IconName::RotateCcw, "Rotate left", open) {
        shell.turn_view(false);
    }
    if square(ui, IconName::Shrink, "Fit page", open) {
        shell.zoom_mode(ZoomMode::FitPage);
    }
    if square(ui, IconName::Search, "Search", true) {
        shell.show_panel(Panel::Search);
    }
}

/// A square button showing `icon`, with `tip` as its tooltip: whether it was clicked.
fn square(ui: &mut Ui<'_>, icon: IconName, tip: &'static str, enabled: bool) -> bool {
    ui.button(tr(tip)).icon(icon).icon_only().ghost().disabled(!enabled).tooltip(tr(tip)).clicked()
}

/// The page the view is on, in a small box.
fn page_pill(ui: &mut Ui<'_>, label: String) {
    let theme = ui.theme();
    let style = Style::row().w(TILE).h(PILL).items_center().justify_center().rounded(theme.radius_sm).border(1.0, theme.border);
    ui.container(style).children(|ui| {
        ui.text(label).text_sm().tabular_nums(true);
    });
}

/// The zoom percentage, whose menu opens towards the page it acts on.
fn zoom_menu(ui: &mut Ui<'_>, zoom: f32, open: bool) -> Option<ZoomChoice> {
    let text = format!("{:.0}%", zoom * 100.0);
    let trigger = ui.button(text).small().ghost().disabled(!open).tooltip(tr("Zoom")).response();
    let mut choice = None;
    ui.dropdown_menu(&trigger).side(Side::Left).children(|ui| {
        if ui.menu_item(tr("Fit width")).clicked() {
            choice = Some(ZoomChoice::Mode(ZoomMode::FitWidth));
        }
        if ui.menu_item(tr("Fit page")).clicked() {
            choice = Some(ZoomChoice::Mode(ZoomMode::FitPage));
        }
        if ui.menu_item(tr("Actual size")).clicked() {
            choice = Some(ZoomChoice::Mode(ZoomMode::Actual));
        }
        ui.menu_separator();
        for level in ZOOM_LEVELS {
            if ui.menu_item(format!("{:.0}%", level * 100.0)).clicked() {
                choice = Some(ZoomChoice::Level(level));
            }
        }
    });
    choice
}

/// Sets the zoom to `level` times the page's real size.
fn zoom_to(shell: &mut Shell, level: f32) {
    let current = shell.active_tab().map_or(1.0, |tab| tab.view.zoom).max(MIN_ZOOM);
    shell.zoom(level / current);
}
