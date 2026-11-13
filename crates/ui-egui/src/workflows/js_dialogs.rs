//! The independent desktop console and the modal JavaScript dialogs.

use craft::behavior::{DisplayOrder, ItemSource, Selection};
use craft::ui::contract::{Bind, CollectionEvent, Props as _, Scroll, SelectMode, Show as _, ShowCollection as _, ShowContainer as _};
use craft::ui::dialog::Dialog;
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::Stack;
use craft::ui::list::{List, ListRow};
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::text::{SelectableText, TextField};
use pdfcraft_engine::Edit;

use crate::PdfCraftApp;

/// Document JavaScripts: the script being edited.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DocJsDraft {
    pub name: String,
    pub script: String,
}

/// Which JavaScript dialog is open.
#[derive(Clone, Debug, PartialEq)]
pub enum JsDialog {
    /// The console, over `PdfCraftApp::js_console`.
    Console,
    /// Document JavaScripts with the script being edited.
    DocumentScripts(DocJsDraft),
}

/// Opens the console, bringing an existing native window to the front.
pub(crate) fn open_console(app: &mut PdfCraftApp, ctx: &egui::Context) {
    #[cfg(target_arch = "wasm32")]
    {
        app.js_dialog = Some(JsDialog::Console);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(viewport) = app.js_console.viewport {
            restore_and_focus(ctx, viewport);
        }
        app.js_console.open = true;
    }
    ctx.request_repaint_of(egui::ViewportId::ROOT);
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn restore_and_focus(ctx: &egui::Context, viewport: egui::ViewportId) {
    ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Focus);
}

impl PdfCraftApp {
    /// The console has its own visibility on desktop and uses the JavaScript dialog on the web.
    pub fn console_open(&self) -> bool {
        #[cfg(target_arch = "wasm32")]
        {
            self.js_dialog == Some(JsDialog::Console)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.js_console.open
        }
    }

    pub(crate) fn close_console(&mut self) {
        #[cfg(target_arch = "wasm32")]
        if self.js_dialog == Some(JsDialog::Console) {
            self.js_dialog = None;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.js_console.open = false;
            self.js_console.viewport = None;
        }
    }
}

/// Opens Document JavaScripts with an empty draft.
pub(crate) fn open_document_scripts(app: &mut PdfCraftApp) {
    app.js_dialog = Some(JsDialog::DocumentScripts(DocJsDraft::default()));
}

/// Shows the JavaScript windows and applies their actions.
pub(crate) fn show(app: &mut PdfCraftApp, ui: &mut egui::Ui) {
    #[cfg(not(target_arch = "wasm32"))]
    if app.console_open() {
        let mut open = true;
        console(app, ui, &mut open, true);
        if !open {
            app.close_console();
        }
    }
    // Taken out so the body may borrow the app; put back below unless the dialog closed.
    let Some(dialog) = app.js_dialog.take() else { return };
    let mut open = true;
    let dialog = match dialog {
        JsDialog::Console => {
            console(app, ui, &mut open, false);
            JsDialog::Console
        }
        JsDialog::DocumentScripts(mut draft) => {
            document_scripts(app, ui, &mut open, &mut draft);
            JsDialog::DocumentScripts(draft)
        }
    };
    // A run may have opened a dialog of its own; that one wins.
    if open && app.js_dialog.is_none() {
        app.js_dialog = Some(dialog);
    }
}

#[derive(Clone, Copy)]
enum Action {
    Run,
    Clear,
    Save,
    Delete,
    Close,
}

fn console(app: &mut PdfCraftApp, ui: &mut egui::Ui, open: &mut bool, separate: bool) {
    let document = app.active_ids().and_then(|(_, id)| app.session.get(id)).map(|doc| doc.name.as_str());
    let can_run = document.is_some() && !app.modal_open_except_console();
    let actions = [
        (Action::Run, FooterButton::new(tl!("Run"), DialogRole::Accept).enabled(can_run).stays_open(true)),
        (Action::Clear, FooterButton::new(tl!("Clear"), DialogRole::Other).stays_open(true)),
        (Action::Close, FooterButton::new(tl!("Close"), DialogRole::Cancel)),
    ];
    let buttons: Vec<FooterButton> = actions.iter().map(|(_, b)| b.clone()).collect();
    let javascript = app.session.javascript();
    let mut submitted = false;
    #[cfg(not(target_arch = "wasm32"))]
    let mut native_close_requested = false;
    let console = &mut app.js_console;
    let mut dialog = Dialog::new(tl!("JavaScript Console")).opened(Bind::bound(&mut *open)).buttons(buttons);
    if separate {
        dialog = dialog
            .id(egui::Id::new("pdfcraft-js-console"))
            .modeless()
            .resizable(true)
            .overlay(|overlay| overlay.size(egui::vec2(680.0, 440.0)).min_size(egui::vec2(450.0, 300.0)))
            .viewport();
    }
    let shown = dialog.show(ui, |ui, _cx| {
        #[cfg(not(target_arch = "wasm32"))]
        if separate {
            let viewport = ui.ctx().viewport_id();
            console.viewport = (viewport != egui::ViewportId::ROOT).then_some(viewport);
            native_close_requested = console.viewport.is_some() && ui.input(|input| input.viewport().close_requested());
        }
        if let Some(document) = document {
            Text::new(document).shade(Shade::Muted).show(ui);
        } else {
            Text::new(tl!("Open a document first")).shade(Shade::Muted).show(ui);
        }
        if !javascript {
            Text::new(tl!("JavaScript is turned off (Preferences ▸ JavaScript).")).shade(Shade::Muted).show(ui);
        }
        Stack::new().scroll(Scroll::vertical().anchored_end()).show(ui, |ui, _| {
            if console.log.is_empty() {
                Text::new(tl!("Output appears here.")).shade(Shade::Muted).show(ui);
            } else {
                SelectableText::new(tl!("Output"), &console.log.join("\n")).multiline().mono().show(ui);
            }
        });
        let input = TextField::new(tl!("JavaScript"), Bind::bound(&mut console.input))
            .enabled(can_run)
            .lines(4)
            .mono()
            .tab_inserts(true)
            .submits()
            .placeholder(tl!("JavaScript, e.g. getField(\"total\").value"))
            .show(ui);
        submitted = input.submitted;
    });
    // Closing the tool window can leave an unrelated modal open in the document window.
    #[cfg(not(target_arch = "wasm32"))]
    if native_close_requested {
        *open = false;
    }
    let picked = shown.output.picked.and_then(|at| actions.get(at)).map(|(a, _)| *a);
    let ctx = ui.ctx().clone();
    match picked {
        Some(Action::Run) => app.run_console(&ctx),
        Some(Action::Clear) => app.js_console.log.clear(),
        _ if can_run && submitted => app.run_console(&ctx),
        _ => {}
    }
}

/// The scripts as the list's item source, keyed by position.
struct ScriptRows(usize);

impl DisplayOrder<usize> for ScriptRows {
    fn len(&self) -> usize {
        self.0
    }

    fn key(&self, at: usize) -> usize {
        at
    }
}

impl ItemSource<usize> for ScriptRows {}

fn document_scripts(app: &mut PdfCraftApp, ui: &mut egui::Ui, open: &mut bool, draft: &mut DocJsDraft) {
    let scripts = app.active_ids().and_then(|(_, id)| app.session.get(id)).map(|d| d.document_scripts()).unwrap_or_default();
    let actions = [
        (Action::Save, FooterButton::new(tl!("Save"), DialogRole::Accept).stays_open(true)),
        (Action::Delete, FooterButton::new(tl!("Delete"), DialogRole::Destructive).stays_open(true)),
        (Action::Close, FooterButton::new(tl!("Close"), DialogRole::Cancel)),
    ];
    let buttons: Vec<FooterButton> = actions.iter().map(|(_, b)| b.clone()).collect();
    let shown = Dialog::new(tl!("Document JavaScripts")).opened(Bind::bound(&mut *open)).buttons(buttons).show(ui, |ui, _cx| {
        TextField::new(tl!("Script Name:"), Bind::bound(&mut draft.name)).show(ui);
        if scripts.is_empty() {
            Text::new(tl!("This document has no document-level scripts.")).shade(Shade::Muted).show(ui);
        } else {
            let before = scripts.iter().position(|(n, _)| *n == draft.name);
            let mut selection = before.map_or_else(Selection::default, Selection::single);
            let source = ScriptRows(scripts.len());
            // A short list that scrolls its own rows, above the script.
            let out = List::new(tl!("Document JavaScripts"))
                .select(SelectMode::Single)
                .selection(Bind::bound(&mut selection))
                .max_rows(5)
                .show_items(ui, &source, &mut |&at, icx| {
                    let name = scripts.get(at).map(|(n, _)| n.clone()).unwrap_or_default();
                    ListRow::new(name).striped(icx.at % 2 == 1)
                });
            // Only the pass's own pick copies; a drained event list is empty on a second pass.
            if out.events.iter().any(|e| !matches!(e, CollectionEvent::Column(_)))
                && selection.lead != before
                && let Some((name, script)) = selection.lead.and_then(|at| scripts.get(at))
            {
                *draft = DocJsDraft { name: name.clone(), script: script.clone() };
            }
        }
        TextField::new(tl!("Script"), Bind::bound(&mut draft.script)).lines(8).mono().tab_inserts(true).show(ui);
    });
    let name = draft.name.trim().to_string();
    let picked = shown.output.picked.and_then(|at| actions.get(at)).map(|(a, _)| *a);
    match picked {
        Some(Action::Save) if !name.is_empty() => {
            app.apply_edit(ui.ctx(), Edit::SetDocumentScript { name, script: Some(draft.script.clone()) });
        }
        Some(Action::Delete) if scripts.iter().any(|(n, _)| *n == name) => {
            app.apply_edit(ui.ctx(), Edit::SetDocumentScript { name, script: None });
            *draft = DocJsDraft::default();
        }
        _ => {}
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn reopening_a_minimized_console_restores_then_focuses_it() {
        let ctx = egui::Context::default();
        let viewport = egui::ViewportId::from_hash_of("console test");
        let mut app = PdfCraftApp::for_unit_tests();
        open_console(&mut app, &ctx);
        app.js_console.viewport = Some(viewport);
        let mut input = egui::RawInput::default();
        input.viewports.insert(viewport, egui::ViewportInfo { minimized: Some(true), ..Default::default() });
        let output = ctx.run_logic(&input, |ctx| open_console(&mut app, ctx));
        assert_eq!(output.viewport_commands[&viewport], [egui::ViewportCommand::Minimized(false), egui::ViewportCommand::Focus]);
    }

    #[test]
    fn native_console_close_request_closes_only_the_console() {
        use craft::host::target::{Caps, Os, ShellInfo};
        use std::sync::Arc;

        let ctx = egui::Context::default();
        let shell = ShellInfo::default().caps(Caps::native(Os::Linux));
        let spec = craft::ui::InstallSpec::new(shell, Arc::new(craft::window::system::NoWindows));
        craft::ui::shell::embed::install(&ctx, spec, &crate::fonts::ui_fonts(crate::i18n::Lang::EN)).unwrap();
        ctx.set_embed_viewports(false);
        egui::Context::set_immediate_viewport_renderer(|ctx, immediate| {
            let viewport = immediate.ids.this;
            let mut child_info = egui::ViewportInfo::default();
            child_info.events.push(egui::ViewportEvent::Close);
            let mut draw = immediate.viewport_ui_cb;
            let _ = ctx.run_ui(
                egui::RawInput {
                    viewport_id: viewport,
                    viewports: [(viewport, child_info)].into_iter().collect(),
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(680.0, 440.0))),
                    ..Default::default()
                },
                |ui| draw(ui),
            );
        });
        let mut app = PdfCraftApp::for_unit_tests();
        app.open_preferences();
        open_console(&mut app, &ctx);
        let _ = ctx.run_ui(
            egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0))), ..Default::default() },
            |ui| show(&mut app, ui),
        );
        assert!(!app.console_open());
        assert!(app.preferences.is_some());
    }

    #[test]
    fn minimum_console_size_can_scroll_the_close_button_into_view() {
        use egui_kittest::{Harness, kittest::Queryable};

        let mut app = PdfCraftApp::for_unit_tests();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        let mut h = Harness::builder()
            .with_size(egui::vec2(450.0, 300.0))
            .with_context_setup(PdfCraftApp::install_runtime)
            .build_ui_state(
                |ui, app| {
                    let mut open = true;
                    console(app, ui, &mut open, true);
                },
                app,
            );
        h.get_by_label("Close").scroll_to_me();
        h.run();
        let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(450.0, 300.0));
        let close = h.get_by_label("Close").rect();
        assert!(viewport.contains_rect(close), "Close at {close:?} must fit within {viewport:?}");
    }
}
