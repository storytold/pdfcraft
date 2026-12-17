//! F11's floating tool: the one bar left in clean full screen. The page fills the screen alone
//! (no title bar, mode bar, rails or panels); this movable, resizable window holds the tools and
//! view controls those bars carried — the quick tools on its first row, the view rail's row on
//! its second — so nothing is reachable only by leaving full screen. Drag its title to move it,
//! its corner to resize it, or put it away with its hide-tools button and keep reading: the button
//! toggles, it does not close — there is no ×, and a small show-tools button stays at the top corner
//! and brings it back. F11 or Esc leaves full screen either way.

use craft::behavior::IconId;
use craft::ui::buttons::IconButton;
use craft::ui::contract::{Props as _, Show as _};

use super::view_rail;
use crate::PdfCraftApp;

/// The quick tools the floating tool carries, as (icon, command): the rail's own tools, then the
/// comment tools a reader reaches for most. Every row is a registered command, so the automation
/// interface can do everything the tool does.
const TOOLS: [(&str, &str); 8] = [
    ("mouse_pointer_2", "view.select_tool"),
    ("hand", "view.hand_tool"),
    ("crop", "page.crop"),
    ("text-cursor-input", "edit.edit_text"),
    ("pencil", "comment.ink"),
    ("highlighter", "comment.highlight"),
    ("eraser", "comment.eraser"),
    ("sticky-note", "comment.note"),
];

/// Shows the floating tool while F11's full screen stands (`PdfCraftApp::floating_tools`), and
/// while it is put away, the small toggle that brings it back (`PdfCraftApp::f11_active`).
pub(crate) fn show(app: &mut PdfCraftApp, ui: &mut egui::Ui) {
    if !app.f11_active || !app.screen_mode.body_only() {
        return;
    }
    if !app.floating_tools {
        show_toggle(app, ui);
        return;
    }
    let mut hide = false;
    // No close button: the tool is toggled with its buttons (hide here, show at the corner), never
    // dismissed into nowhere by an ×.
    egui::Window::new(tl!("Tools").to_string())
        .id(ui.scope_id().with("pdfcraft-f11-floating-tool"))
        .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -12.0))
        .default_size(egui::vec2(560.0, 96.0))
        .min_width(280.0)
        .resizable(true)
        .movable(true)
        .show(ui.ctx(), |ui| {
            ui.horizontal(|ui| {
                for (icon, command) in TOOLS {
                    IconButton::command(IconId::new(icon), command).show(ui);
                }
                ui.separator();
                if IconButton::new(IconId::new("eye_off")).label(tl!("Hide tools").to_string()).show(ui).clicked() {
                    hide = true;
                }
                IconButton::command(IconId::new("monitor"), "view.full_screen_with_menu_bar").label(tl!("Exit full screen").to_string()).show(ui);
            });
            ui.separator();
            ui.horizontal(|ui| view_rail::show_floating(app, ui));
        });
    if hide {
        // The hide toggle puts it away; the clean page stays, the show toggle stands at the
        // corner, and F11 or Esc still leaves full screen.
        app.floating_tools = false;
    }
}

/// The corner button standing while the floating tool is put away: one click brings it back,
/// in place, where it was left.
fn show_toggle(app: &mut PdfCraftApp, ui: &mut egui::Ui) {
    let width = ui.ctx().input(|input| input.viewport().inner_rect.map_or(0.0, |rect| rect.width()));
    let mut show_it = false;
    egui::Area::new(ui.scope_id().with("pdfcraft-f11-show-tools")).fixed_pos(egui::pos2((width - 52.0).max(8.0), 10.0)).show(ui.ctx(), |ui| {
        if IconButton::new(IconId::new("wrench")).label(tl!("Show tools").to_string()).show(ui).clicked() {
            show_it = true;
        }
    });
    if show_it {
        app.floating_tools = true;
    }
}
