//! What the commands do. Every menu item, toolbar button and keyboard shortcut ends here with
//! the id the engine's registry gives it.

use cpui::Ui;
use pdfcraft_engine::commands as registry;

use crate::app::Shell;
use crate::canvas::Tool;
use crate::dialogs::Dialog;
use crate::files;
use crate::panels::Panel;
use crate::text::{fill, found, tr};
use crate::view::{Layout, ZoomMode};
use crate::{annotate, exchange, export, forms, marks, organize, protect, structure};

/// Runs the commands the interface asked for this frame. A command the registry says cannot run
/// now is not run: the status bar says why, as a greyed-out menu item would.
pub fn run_pending(shell: &mut Shell, ui: &mut Ui<'_>) {
    for id in std::mem::take(&mut shell.pending) {
        if let Some(spec) = registry::command(id)
            && !registry::is_enabled(spec, &shell.session, shell.active_id())
        {
            let why = disabled_reason(spec, shell);
            shell.say(why);
            continue;
        }
        run(shell, id, ui);
    }
}

/// Why the registry says `spec` cannot run now, in words the status bar can show.
fn disabled_reason(spec: &registry::CommandSpec, shell: &Shell) -> String {
    use registry::Needs;
    let Some(doc) = shell.active_doc() else {
        return tr("Open a document first").to_string();
    };
    match spec.needs {
        Needs::Undo => tr("There is nothing to undo").to_string(),
        Needs::Redo => tr("There is nothing to redo").to_string(),
        Needs::FillForms => tr("This document has no form field you can fill in").to_string(),
        Needs::HasComments => tr("This document has no comments").to_string(),
        Needs::HasFields => tr("This document has no form field").to_string(),
        Needs::HasRedactions => tr("This document has no redaction mark: mark text, areas or pages first").to_string(),
        // Restricted documents ask for their permissions password instead, so a page mark or a
        // password that cannot be changed is the document's own state.
        Needs::Marks(kind) if doc.allows_modification() => fill("This document has no {} to change", &[&mark_name(kind)]),
        Needs::Unlock => tr("This document has no restrictions to lift").to_string(),
        Needs::Security | Needs::ProtectedSecurity if doc.allows_security_change() => tr("This document isn't password-protected").to_string(),
        Needs::TwoPageView => tr("The cover page shows in two-page view").to_string(),
        _ => tr("This document does not allow that").to_string(),
    }
}

/// What a kind of page mark is called in the interface.
fn mark_name(kind: pdfcraft_engine::MarkKind) -> &'static str {
    match kind {
        pdfcraft_engine::MarkKind::HeaderFooter => tr("header or footer"),
        pdfcraft_engine::MarkKind::Watermark => tr("watermark"),
        pdfcraft_engine::MarkKind::Background => tr("background"),
        pdfcraft_engine::MarkKind::PrinterMarks => tr("printer marks"),
    }
}

/// Runs one command.
pub fn run(shell: &mut Shell, id: &str, ui: &mut Ui<'_>) {
    match id {
        // File
        "file.open" => files::ask_open(ui),
        "file.save" => {
            if !shell.save_active() {
                ask_save_as(shell, ui);
            }
        }
        "file.save_as" => ask_save_as(shell, ui),
        "file.close" => {
            if let Some(index) = shell.active {
                shell.request_close(index);
            }
        }
        "file.close_all" => shell.request_close_all(),
        "file.revert" => revert(shell),
        "file.clear_recent" => {
            shell.settings.forget_recent();
            shell.settings_changed();
        }
        "file.properties" => shell.dialog = Dialog::Properties,
        "create.blank" => shell.create_blank(),

        // Edit
        "edit.undo" => shell.undo(),
        "edit.redo" => shell.redo(),
        "edit.find" | "edit.advanced_search" => shell.show_panel(Panel::Search),
        "edit.copy" => {
            shell.with_canvas(|canvas, _| canvas.copy_selection(ui));
        }

        // View: tools
        "view.select_tool" => shell.set_tool(Tool::Select),
        "view.hand_tool" => shell.set_tool(Tool::Hand),

        // View: zoom
        "view.zoom.in" => shell.zoom_step(false),
        "view.zoom.out" => shell.zoom_step(true),
        "view.zoom.fit_width" | "view.fit_width_scrolling" => shell.zoom_mode(ZoomMode::FitWidth),
        "view.zoom.page_level" | "view.fit_visible" | "view.fit_one_page" => shell.zoom_mode(ZoomMode::FitPage),
        "view.zoom.actual_size" => shell.zoom_mode(ZoomMode::Actual),

        // View: turn and layout
        "view.rotate.cw" => shell.turn_view(true),
        "view.rotate.ccw" => shell.turn_view(false),
        "view.layout.single" => set_layout(shell, Layout::Single),
        "view.layout.two_up" => set_layout(shell, Layout::TwoUp),
        "view.continuous" => toggle_continuous(shell),
        "view.page_gaps" => toggle_gaps(shell),
        "view.layout.cover" => {
            if let Some(tab) = shell.active_tab() {
                tab.view.cover = !tab.view.cover;
            }
        }

        // View: pages
        "view.first_page" => shell.go_to_page(0),
        "view.last_page" => {
            let last = shell.active_doc().map_or(0, |doc| doc.info.pages.len().saturating_sub(1));
            shell.go_to_page(last);
        }
        "view.next_page" => shell.step_page(true),
        "view.previous_page" => shell.step_page(false),
        "view.previous_view" => step_view(shell, false),
        "view.next_view" => step_view(shell, true),

        // View: chrome
        "view.side_panel" => {
            match shell.panel {
                Some(_) => shell.panel = None,
                None => shell.panel = Some(Panel::Pages),
            }
            shell.settings_changed();
        }
        "view.tools_pane" => {
            shell.tools_pane = !shell.tools_pane;
            shell.settings_changed();
        }
        "view.toggle_interface" | "view.read_mode" => shell.chrome_hidden = !shell.chrome_hidden,
        "view.full_screen" | "view.full_screen_with_menu_bar" => {
            shell.fullscreen = !shell.fullscreen;
            ui.set_fullscreen(shell.fullscreen);
        }
        "view.next_tab" => step_tab(shell, true),
        "view.previous_tab" => step_tab(shell, false),
        "view.theme" => cycle_theme(shell),
        "view.theme.system" => set_theme(shell, "system"),
        "view.theme.light" => set_theme(shell, "light"),
        "view.theme.dark" => set_theme(shell, "dark"),
        "comment.list" => shell.show_panel(Panel::Comments),
        "form.fields" => shell.show_panel(Panel::Fields),
        "sign.panel" => shell.show_panel(Panel::Signatures),

        // Help
        "help.about" => shell.dialog = Dialog::About,
        "help.shortcuts" => shell.dialog = Dialog::Shortcuts,

        // The tools: each module takes the commands it owns.
        other => {
            if annotate::run(shell, other, ui)
                || organize::run(shell, other, ui)
                || structure::run(shell, other, ui)
                || forms::run(shell, other, ui)
                || exchange::run(shell, other, ui)
                || marks::run(shell, other, ui)
                || protect::run(shell, other, ui)
                || export::run(shell, other, ui)
            {
                return;
            }
            let label = registry::command(other).map_or(other, |spec| spec.label);
            shell.say(fill("{} is not part of this build yet.", &[&found(label)]));
        }
    }
}

fn ask_save_as(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(doc) = shell.active_doc() else { return };
    let name = files::suggested_name(&doc.name);
    files::ask_save_as(ui, &name);
}

fn revert(shell: &mut Shell) {
    let Some(id) = shell.active_id() else { return };
    match shell.session.revert(id) {
        Ok(()) => shell.say(tr("Reverted to the last saved version")),
        Err(why) => shell.say(why.to_string()),
    }
}

fn set_layout(shell: &mut Shell, layout: Layout) {
    shell.set_layout(layout);
}

fn toggle_continuous(shell: &mut Shell) {
    let continuous = shell.active_tab().is_some_and(|tab| tab.view.layout != Layout::Single);
    set_layout(shell, if continuous { Layout::Single } else { Layout::Continuous });
}

fn toggle_gaps(shell: &mut Shell) {
    let gaps = shell.active_tab().is_some_and(|tab| tab.view.gaps);
    if let Some(tab) = shell.active_tab() {
        tab.view.gaps = !gaps;
    }
    shell.settings.gaps = !gaps;
    shell.settings_changed();
}

fn step_view(shell: &mut Shell, forward: bool) {
    let Some(tab) = shell.active_tab() else { return };
    let stamp = if forward { tab.forward() } else { tab.back() };
    if let Some(stamp) = stamp {
        tab.apply(stamp);
    }
}

fn step_tab(shell: &mut Shell, forward: bool) {
    let count = shell.tabs.len();
    let Some(active) = shell.active else { return };
    if count < 2 {
        return;
    }
    shell.active = Some(if forward { (active + 1) % count } else { (active + count - 1) % count });
}

fn cycle_theme(shell: &mut Shell) {
    let next = match shell.settings.appearance.as_str() {
        "system" => "light",
        "light" => "dark",
        _ => "system",
    };
    set_theme(shell, next);
}

fn set_theme(shell: &mut Shell, appearance: &str) {
    shell.set_appearance(appearance);
}
