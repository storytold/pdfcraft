//! The independent desktop console and the modal JavaScript dialogs.

#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Arc, Mutex, PoisonError};

use craft::behavior::{DisplayOrder, ItemSource, Selection};
use craft::ui::contract::{Bind, CollectionEvent, Props as _, Scroll, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, Sizing};
use craft::ui::dialog::Dialog;
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::Stack;
use craft::ui::list::{List, ListRow};
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::text::{SelectableText, TextField};
use pdfcraft_engine::{DocId, Edit};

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
        if let Some(window) = &app.deferred_console {
            let mut window = window.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(ConsoleAction::Close { reopen }) = window.actions.last_mut() {
                // Finish the old window's queued actions in the regular logic pass before reopening.
                *reopen = true;
            } else {
                restore_and_focus(ctx, console_viewport_id());
            }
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

    pub(crate) fn close_console(&mut self, _ctx: &egui::Context) {
        #[cfg(target_arch = "wasm32")]
        if self.js_dialog == Some(JsDialog::Console) {
            self.js_dialog = None;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.js_console.open = false;
            detach_deferred_console(self, _ctx);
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
        if craft::ui::runtime::windows::WindowHost::of(ui.ctx()).opens_windows() {
            show_deferred_console(app, ui.ctx());
        } else {
            detach_deferred_console(app, ui.ctx());
            let mut open = true;
            console(app, ui, &mut open, ConsoleMount::Embedded);
            if !open {
                app.close_console(ui.ctx());
            }
        }
    }
    // Taken out so the body may borrow the app; put back below unless the dialog closed.
    let Some(dialog) = app.js_dialog.take() else { return };
    let mut open = true;
    let dialog = match dialog {
        JsDialog::Console => {
            console(app, ui, &mut open, ConsoleMount::Modal);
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

#[derive(Clone, Copy)]
enum ConsoleMount {
    Modal,
    #[cfg(not(target_arch = "wasm32"))]
    Embedded,
    #[cfg(not(target_arch = "wasm32"))]
    Native,
}

#[derive(PartialEq)]
struct ConsoleView {
    document: Option<(DocId, String)>,
    can_run: bool,
    javascript: bool,
}

impl ConsoleView {
    fn of(app: &PdfCraftApp) -> Self {
        let document = app.active_ids().and_then(|(_, id)| app.session.get(id).map(|doc| (id, doc.name.clone())));
        let can_run = document.is_some() && !app.modal_open_except_console();
        Self { document, can_run, javascript: app.session.javascript() }
    }
}

struct ConsoleResponse {
    action: Option<Action>,
    #[cfg(not(target_arch = "wasm32"))]
    edited: bool,
}

fn console(app: &mut PdfCraftApp, ui: &mut egui::Ui, open: &mut bool, mount: ConsoleMount) {
    let view = ConsoleView::of(app);
    let console = &mut app.js_console;
    let response = draw_console(ui, open, mount, &view, &mut console.input, &console.log);
    match response.action {
        Some(Action::Run) => app.run_console(ui.ctx()),
        Some(Action::Clear) => app.js_console.clear_log(),
        _ => {}
    }
}

fn draw_console(
    ui: &mut egui::Ui,
    open: &mut bool,
    mount: ConsoleMount,
    view: &ConsoleView,
    input: &mut String,
    log: &[String],
) -> ConsoleResponse {
    let actions = [
        (Action::Run, FooterButton::new(tl!("Run"), DialogRole::Accept).enabled(view.can_run).stays_open(true)),
        (Action::Clear, FooterButton::new(tl!("Clear"), DialogRole::Other).stays_open(true)),
        (Action::Close, FooterButton::new(tl!("Close"), DialogRole::Cancel)),
    ];
    let buttons: Vec<FooterButton> = actions.iter().map(|(_, button)| button.clone()).collect();
    let mut submitted = false;
    #[cfg(not(target_arch = "wasm32"))]
    let mut edited = false;
    let dialog = Dialog::new(tl!("JavaScript Console")).opened(Bind::bound(&mut *open)).buttons(buttons);
    let dialog = match mount {
        ConsoleMount::Modal => dialog,
        #[cfg(not(target_arch = "wasm32"))]
        ConsoleMount::Embedded => dialog
            .id(egui::Id::unique("pdfcraft-js-console"))
            .modeless()
            .resizable(true)
            .overlay(|overlay| overlay.size(egui::vec2(680.0, 440.0)).min_size(egui::vec2(450.0, 300.0))),
        #[cfg(not(target_arch = "wasm32"))]
        ConsoleMount::Native => {
            let window = ui.max_rect();
            dialog.modeless().overlay(|overlay| overlay.placed(window).movable(false).body_scroll(false))
        }
    };
    let shown = dialog.show(ui, |ui, _cx| {
        if let Some((_, document)) = &view.document {
            Text::new(document.clone()).shade(Shade::Muted).show(ui);
        } else {
            Text::new(tl!("Open a document first")).shade(Shade::Muted).show(ui);
        }
        if !view.javascript {
            Text::new(tl!("JavaScript is turned off (Preferences ▸ JavaScript).")).shade(Shade::Muted).show(ui);
        }
        let log_area = Stack::new().scroll(Scroll::vertical().anchored_end());
        let log_area = match mount {
            // The native dialog's body is fixed to the window. The log takes the room the editor leaves.
            #[cfg(not(target_arch = "wasm32"))]
            ConsoleMount::Native => log_area.fill(),
            // A dialog with a scrolling body gives an inline stack unbounded height.
            _ => log_area.room_height(220.0),
        };
        log_area.show(ui, |ui, _| {
            if log.is_empty() {
                Text::new(tl!("Output appears here.")).shade(Shade::Muted).show(ui);
            } else {
                SelectableText::new(tl!("Output"), &log.join("\n")).multiline().mono().show(ui);
            }
        });
        let field = TextField::new(tl!("JavaScript"), Bind::bound(input))
            .enabled(view.can_run)
            .sizing(Sizing::FillWidth)
            .lines(4)
            .mono()
            .tab_inserts(true)
            .submits()
            .placeholder(tl!("JavaScript, e.g. getField(\"total\").value"))
            .show(ui);
        submitted |= field.submitted;
        #[cfg(not(target_arch = "wasm32"))]
        {
            edited |= !field.events.is_empty();
        }
    });
    let picked = shown.output.picked.and_then(|at| actions.get(at)).map(|(action, _)| *action);
    ConsoleResponse {
        action: picked.or_else(|| (view.can_run && submitted).then_some(Action::Run)),
        #[cfg(not(target_arch = "wasm32"))]
        edited,
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn console_viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("pdfcraft-js-console")
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(PartialEq)]
struct ConsoleAppearance {
    language: crate::i18n::Lang,
    theme: craft::theme::ModeChoice,
    motion: craft::theme::MotionChoice,
    scale: Option<f32>,
    system_theme: Option<egui::Theme>,
}

#[cfg(not(target_arch = "wasm32"))]
fn console_appearance(app: &PdfCraftApp, ctx: &egui::Context) -> ConsoleAppearance {
    ConsoleAppearance {
        language: crate::i18n::Lang::from_pref(&app.language),
        theme: app.theme_preference,
        motion: app.animation_effects,
        scale: app.ui_scale,
        system_theme: ctx.system_theme(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) type DeferredConsole = Arc<Mutex<ConsoleWindow>>;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct ConsoleWindow {
    view: ConsoleView,
    appearance: ConsoleAppearance,
    log: Arc<Vec<String>>,
    input: String,
    edited: bool,
    closed: bool,
    actions: Vec<ConsoleAction>,
}

#[cfg(not(target_arch = "wasm32"))]
enum ConsoleAction {
    Run { document: DocId, source: String },
    Clear,
    Close { reopen: bool },
}

#[cfg(not(target_arch = "wasm32"))]
impl ConsoleWindow {
    fn new(app: &PdfCraftApp, ctx: &egui::Context) -> Self {
        Self {
            view: ConsoleView::of(app),
            appearance: console_appearance(app, ctx),
            log: Arc::clone(&app.js_console.log),
            input: app.js_console.input.clone(),
            edited: false,
            closed: false,
            actions: Vec::new(),
        }
    }

    fn draw(&mut self, ui: &mut egui::Ui) {
        if self.closed {
            return;
        }
        let ctx = ui.ctx().clone();
        let mut open = !ui.input(|input| input.viewport().close_requested());
        if open {
            let previous_language = crate::i18n::current();
            crate::i18n::set_current(self.appearance.language);
            ctx.accesskit_node_builder(egui::accesskit_root_id(), |root| root.set_label(tl!("JavaScript Console").to_string()));
            let response = draw_console(ui, &mut open, ConsoleMount::Native, &self.view, &mut self.input, &self.log);
            crate::i18n::set_current(previous_language);
            self.edited |= response.edited;
            let action = match response.action {
                Some(Action::Run) if self.view.can_run => self.view.document.as_ref().map(|(document, _)| {
                    ConsoleAction::Run { document: *document, source: self.input.clone() }
                }),
                Some(Action::Clear) => Some(ConsoleAction::Clear),
                _ => None,
            };
            if let Some(action) = action {
                self.actions.push(action);
                ctx.request_repaint_of(egui::ViewportId::ROOT);
            }
        }
        if !open {
            self.request_close(&ctx);
        }
    }

    fn request_close(&mut self, ctx: &egui::Context) {
        if !self.closed {
            self.closed = true;
            self.actions.push(ConsoleAction::Close { reopen: false });
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn show_deferred_console(app: &mut PdfCraftApp, ctx: &egui::Context) {
    let viewport = console_viewport_id();
    if app.deferred_console.is_none() {
        app.deferred_console = Some(Arc::new(Mutex::new(ConsoleWindow::new(app, ctx))));
        ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Visible(true));
    }
    publish_console(app, ctx);
    let Some(window) = app.deferred_console.clone() else { return };
    let builder = egui::ViewportBuilder::default()
        .with_title(tl!("JavaScript Console"))
        .with_app_id(app.desktop_app_id)
        .with_inner_size([680.0, 440.0])
        .with_min_inner_size([450.0, 300.0]);
    ctx.show_viewport_deferred(viewport, builder, move |ui, _| {
        let language = crate::i18n::current();
        if let Err(message) = pdfcraft_engine::guard(|| window.lock().unwrap_or_else(PoisonError::into_inner).draw(ui)) {
            crate::i18n::set_current(language);
            log::error!("a JavaScript console frame panicked and was caught: {message}");
            window.lock().unwrap_or_else(PoisonError::into_inner).request_close(ui.ctx());
        }
    });
}

#[cfg(not(target_arch = "wasm32"))]
fn detach_deferred_console(app: &mut PdfCraftApp, ctx: &egui::Context) {
    if let Some(window) = app.deferred_console.take() {
        let mut window = window.lock().unwrap_or_else(PoisonError::into_inner);
        if window.edited {
            app.js_console.input.clone_from(&window.input);
        }
        window.closed = true;
        ctx.send_viewport_cmd_to(console_viewport_id(), egui::ViewportCommand::Visible(false));
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn publish_console(app: &PdfCraftApp, ctx: &egui::Context) {
    let Some(window) = &app.deferred_console else { return };
    let view = ConsoleView::of(app);
    let appearance = console_appearance(app, ctx);
    let mut window = window.lock().unwrap_or_else(PoisonError::into_inner);
    // Comparing log identities keeps a document repaint independent of the length of the log.
    if view != window.view || appearance != window.appearance || !Arc::ptr_eq(&app.js_console.log, &window.log) {
        window.view = view;
        window.appearance = appearance;
        window.log = Arc::clone(&app.js_console.log);
        ctx.request_repaint_of(console_viewport_id());
    }
}

/// The app executes console requests with its current document and dialog state, including when its UI is hidden.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn poll_deferred_console(app: &mut PdfCraftApp, ctx: &egui::Context) {
    let Some(window) = &app.deferred_console else { return };
    let actions = {
        let mut window = window.lock().unwrap_or_else(PoisonError::into_inner);
        if std::mem::take(&mut window.edited) {
            app.js_console.input.clone_from(&window.input);
        }
        std::mem::take(&mut window.actions)
    };
    for action in actions {
        match action {
            ConsoleAction::Run { document, source }
                if app.active_ids().is_some_and(|(_, id)| id == document) && !app.modal_open_except_console() =>
            {
                app.run_console_source(ctx, &source);
            }
            ConsoleAction::Clear => app.js_console.clear_log(),
            ConsoleAction::Close { reopen } => {
                app.close_console(ctx);
                app.js_console.open = reopen;
                break;
            }
            ConsoleAction::Run { .. } => {}
        }
    }
    publish_console(app, ctx);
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
    use egui_kittest::{Harness, Node, kittest::Queryable};

    fn footer_close<'tree, State>(h: &'tree Harness<'_, State>) -> Node<'tree> {
        h.query_all_by_label("Close")
            .max_by(|a, b| a.rect().center().y.total_cmp(&b.rect().center().y))
            .expect("the console has a footer Close button")
    }

    #[test]
    fn reopening_a_minimized_console_restores_then_focuses_it() {
        let ctx = egui::Context::default();
        let viewport = console_viewport_id();
        let mut app = PdfCraftApp::for_unit_tests();
        open_console(&mut app, &ctx);
        app.deferred_console = Some(Arc::new(Mutex::new(ConsoleWindow::new(&app, &ctx))));
        let mut input = egui::RawInput::default();
        input.viewports.insert(viewport, egui::ViewportInfo { minimized: Some(true), ..Default::default() });
        let output = ctx.run_logic(&input, |ctx| open_console(&mut app, ctx));
        assert_eq!(output.viewport_commands[&viewport], [egui::ViewportCommand::Minimized(false), egui::ViewportCommand::Focus]);
    }

    #[test]
    fn native_console_uses_the_desktop_app_id() {
        for app_id in [crate::STABLE_DESKTOP_APP_ID, "ai.storyteller.pdfcraft.nightly"] {
            let ctx = egui::Context::default();
            ctx.set_embed_viewports(false);
            let mut app = PdfCraftApp::for_unit_tests();
            app.set_desktop_app_id(app_id);
            open_console(&mut app, &ctx);

            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| show_deferred_console(&mut app, ui.ctx()));
            output.textures_delta.clear();
            assert_eq!(output.viewport_output[&console_viewport_id()].builder.app_id.as_deref(), Some(app_id));
        }
    }

    #[test]
    fn reopening_a_closing_console_keeps_its_draft_and_runs_queued_script_once() {
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(false);
        let mut app = PdfCraftApp::for_unit_tests();
        app.open_bytes(&ctx, "form.pdf", None, include_bytes!("../../tests/data/form.pdf").to_vec()).unwrap();
        let document = app.active_ids().unwrap().1;
        app.set_option(&ctx, "js-console", "open").unwrap();

        let mut window = ConsoleWindow::new(&app, &ctx);
        window.actions.push(ConsoleAction::Run { document, source: "6 * 7".into() });
        window.input = "next script".into();
        window.edited = true;
        window.request_close(&ctx);
        app.deferred_console = Some(Arc::new(Mutex::new(window)));

        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| {
            app.set_option(ctx, "js-console", "open").unwrap();
            poll_deferred_console(&mut app, ctx);
        });
        assert!(app.console_open(), "the reopen request survives the queued close");

        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| show_deferred_console(&mut app, ui.ctx()));
        output.textures_delta.clear();
        assert!(output.viewport_output[&console_viewport_id()].commands.contains(&egui::ViewportCommand::Visible(true)));
        poll_deferred_console(&mut app, &ctx);
        assert_eq!(app.js_console.input, "next script");
        assert_eq!(app.js_console.log.as_slice(), ["> 6 * 7", "42"]);
    }

    #[test]
    fn native_console_close_request_closes_only_the_console() {
        use craft::host::target::{Caps, Os, ShellInfo};

        let ctx = egui::Context::default();
        let shell = ShellInfo::default().caps(Caps::native(Os::Linux));
        let spec = craft::ui::InstallSpec::new(shell, Arc::new(craft::window::system::NoWindows));
        craft::ui::shell::embed::install(&ctx, spec, &crate::fonts::ui_fonts(crate::i18n::Lang::EN)).unwrap();
        ctx.set_embed_viewports(false);
        let mut app = PdfCraftApp::for_unit_tests();
        app.open_preferences();
        open_console(&mut app, &ctx);
        let mut output = ctx.run_ui(
            egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0))), ..Default::default() },
            |ui| show(&mut app, ui),
        );
        let viewport = console_viewport_id();
        let draw = output.viewport_output[&viewport].viewport_ui_cb.as_ref().expect("the console has its own draw callback");
        let mut child_info = egui::ViewportInfo::default();
        child_info.events.push(egui::ViewportEvent::Close);
        let mut child_output = ctx.run_ui(
            egui::RawInput {
                viewport_id: viewport,
                viewports: [(viewport, child_info)].into_iter().collect(),
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(680.0, 440.0))),
                ..Default::default()
            },
            |ui| draw(ui),
        );
        child_output.textures_delta.clear();
        output.textures_delta.clear();
        poll_deferred_console(&mut app, &ctx);
        assert!(!app.console_open());
        assert!(app.preferences.is_some());
    }

    #[test]
    fn deferred_run_checks_the_active_document_and_modal_state() {
        let ctx = egui::Context::default();
        let mut app = PdfCraftApp::for_unit_tests();
        let bytes = include_bytes!("../../tests/data/form.pdf").to_vec();
        app.open_bytes(&ctx, "first.pdf", None, bytes.clone()).unwrap();
        let first = app.active_ids().unwrap().1;
        open_console(&mut app, &ctx);
        let window = Arc::new(Mutex::new(ConsoleWindow::new(&app, &ctx)));
        app.deferred_console = Some(Arc::clone(&window));
        let queue_run = || {
            window.lock().unwrap().actions.push(ConsoleAction::Run { document: first, source: "6 * 7".into() });
        };

        app.open_bytes(&ctx, "second.pdf", None, bytes).unwrap();
        assert_ne!(app.active_ids().unwrap().1, first);
        let log = Arc::clone(&app.js_console.log);
        queue_run();
        poll_deferred_console(&mut app, &ctx);
        assert!(Arc::ptr_eq(&log, &app.js_console.log));

        app.active = app.views.iter().position(|view| view.id == first);
        app.open_preferences();
        queue_run();
        poll_deferred_console(&mut app, &ctx);
        assert!(Arc::ptr_eq(&log, &app.js_console.log));

        app.preferences = None;
        queue_run();
        poll_deferred_console(&mut app, &ctx);
        assert!(app.js_console.log.iter().any(|line| line == "42"));
        assert!(Arc::ptr_eq(&app.js_console.log, &window.lock().unwrap().log));
    }

    #[test]
    fn native_console_fills_its_window_with_a_long_log() {
        use egui::accesskit::Role;

        let log: Vec<String> = (0..100).map(|index| format!("Log entry {index}")).collect();
        let view = ConsoleView { document: None, can_run: false, javascript: true };
        let mut h = Harness::builder()
            .with_size(egui::vec2(680.0, 440.0))
            .with_context_setup(PdfCraftApp::install_runtime)
            .build_ui_state(
                move |ui, input| {
                    let mut open = true;
                    draw_console(ui, &mut open, ConsoleMount::Native, &view, input, &log);
                },
                String::new(),
            );
        h.run_steps(4);

        let window = h.ctx.content_rect();
        let dialog = h.get_by_role_and_label(Role::Dialog, "JavaScript Console").rect();
        assert!(dialog.contains_rect(window.shrink(12.0)), "dialog {dialog:?} should fill its window {window:?}");
        assert!(window.contains_rect(footer_close(&h).rect()), "the footer stays visible with a long log");
    }

    #[test]
    fn minimum_console_size_can_scroll_the_close_button_into_view() {
        let mut app = PdfCraftApp::for_unit_tests();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        let mut h = Harness::builder()
            .with_size(egui::vec2(450.0, 300.0))
            .with_context_setup(PdfCraftApp::install_runtime)
            .build_ui_state(
                |ui, app| {
                    let mut open = true;
                    console(app, ui, &mut open, ConsoleMount::Embedded);
                },
                app,
            );
        footer_close(&h).scroll_to_me();
        h.run();
        let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(450.0, 300.0));
        let close = footer_close(&h).rect();
        assert!(viewport.contains_rect(close), "Close at {close:?} must fit within {viewport:?}");
    }
}
