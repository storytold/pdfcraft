//! Help ▸ Keyboard shortcuts: the framework's shortcuts dialog, read-only, over the catalog the keys run on and the
//! keys the document view handles itself.

use craft::keymap::{CommandDef, Keymap, Overrides, Platform, Scopes};
use craft::menu::shortcuts::{DialogState, FixedRow, Options, ShortcutsDialog};

use crate::PdfCraftApp;
use crate::commands::{
    ACTUAL_SIZE, COPY, FIND_NEXT, FIND_PREV, FIRST_PAGE, FIT_WIDTH, LAST_PAGE, PAGE_LEVEL, PAGE_NEXT, PAGE_PREV, ROTATE_CCW, ROTATE_CW, SELECT_ALL,
    ZOOM_IN, ZOOM_OUT,
};

/// The open shortcuts window: its state, the keymap it lists and how it behaves.
pub(crate) struct ShortcutsSession {
    state: DialogState,
    keymap: Keymap,
    options: Options,
    /// The interface language the keymap's labels are in.
    language: &'static str,
}

/// The keymap the window lists: the catalog the keys run on, its labels in the current interface
/// language and each command filed under the menu that lists it. The catalog itself keeps the
/// English labels, and an English label stays an alias, so search finds a command by either.
fn keymap(ctx: &egui::Context, overrides: &Overrides) -> Keymap {
    let defs = crate::commands::catalog::shared_catalog(crate::commands::mac_shortcuts(ctx), crate::commands::windows_shortcuts(ctx))
        .map(|c| c.defs().iter().map(localized).collect())
        .unwrap_or_default();
    Keymap::new(defs, Scopes::new(), Platform::of_egui(ctx.os())).with_overrides(overrides.clone())
}

/// `def` as the window shows it: labelled as the menus label it, under its menu bar path.
fn localized(def: &CommandDef) -> CommandDef {
    let mut def = def.clone();
    let english = std::mem::take(&mut def.label);
    def.label = crate::i18n::menu_label(&def.command.id, &english);
    if def.paths.is_empty()
        && let Some(menu) = crate::menus::menu_path(&def.command.id)
    {
        def.paths.push(menu.iter().map(|title| (*title).to_owned()).chain([english.clone()]).collect());
    }
    if def.label != english {
        def.aliases.push(english);
    }
    def
}

/// The keys the document view handles itself, which no catalog command binds.
fn fixed_rows(ctx: &egui::Context) -> Vec<FixedRow> {
    let mac = crate::commands::mac_shortcuts(ctx);
    let key = |s: pdfcraft_engine::commands::Shortcut| crate::commands::shortcut_text(s, mac);
    let pair = |a, b| format!("{} / {}", key(a), key(b));
    // Key names, translated where a catalog has them (not scanned as UI literals).
    let named = |k: &str| tl!(k).to_string();
    let scroll =
        crate::i18n::fmt(tl!("Zoom in / out (also pinch or {key}-scroll)"), &[("key", pdfcraft_engine::commands::Shortcut::command_name(mac))]);
    let first_last = format!("{} / {}, {}", crate::i18n::key_name("Home"), crate::i18n::key_name("End"), pair(FIRST_PAGE, LAST_PAGE));
    let group = tl!("Document view");
    // PLAN: `.chord(Trigger)` where a catalog binding could clash needs the engine `Shortcut` to `Trigger` conversion (pdf-chrome-w9's catalog)
    [
        (pair(FIND_NEXT, FIND_PREV), tl!("Next / previous match").to_string()),
        (key(COPY), tl!("Copy selected text").to_string()),
        (named("Double-click"), tl!("Select a word").to_string()),
        (crate::i18n::key_name("Esc").to_string(), tl!("Clear selection / close find").to_string()),
        (key(ACTUAL_SIZE), tl!("Actual size").to_string()),
        (key(PAGE_LEVEL), tl!("Zoom to page level").to_string()),
        (key(FIT_WIDTH), tl!("Fit to width").to_string()),
        (pair(ZOOM_IN, ZOOM_OUT), scroll),
        (pair(ROTATE_CW, ROTATE_CCW), tl!("Rotate view").to_string()),
        (first_last, tl!("First / last page").to_string()),
        (format!("← / →, {}", pair(PAGE_PREV, PAGE_NEXT)), tl!("Previous / next page").to_string()),
        (named("V"), tl!("Select (V)").to_string()),
        (named("H / Space (hold)"), tl!("Hand (H)").to_string()),
        (crate::i18n::key_name("Delete").to_string(), tl!("Delete selected pages (Organize)").to_string()),
        (key(SELECT_ALL), tl!("Select all pages (Organize)").to_string()),
    ]
    .into_iter()
    .map(|(keys, label)| FixedRow::new(group, label, keys))
    .collect()
}

impl PdfCraftApp {
    /// Opens the shortcuts window (Help ▸ Keyboard shortcuts, `help.shortcuts`). `ctx` words the fixed rows' keys.
    // PLAN: the sheet gives `open_shortcuts()`; the fixed rows' key names need the context, so callers pass it (pdf-hub-w3, pdf-chrome-w10)
    pub(crate) fn open_shortcuts(&mut self, ctx: &egui::Context) {
        let mut options = Options::default();
        options.editable = false;
        options.fixed = fixed_rows(ctx);
        // The catalog the keys run on, in the app scope; the page view's own keys are the fixed rows.
        let keymap = keymap(ctx, &self.hotkeys.overrides());
        self.shortcuts = Some(ShortcutsSession { state: DialogState::new(), keymap, options, language: crate::i18n::current().code() });
    }

    /// Shows the shortcuts window for one pass; closing it drops the session.
    pub(crate) fn show_shortcuts(&mut self, ui: &mut egui::Ui) {
        let Some(session) = self.shortcuts.as_mut() else {
            return;
        };
        let ShortcutsSession { state, keymap: listed, options, language } = session;
        options.fixed = fixed_rows(ui.ctx());
        // The interface language changed while the window is open: list the labels in the new one.
        if *language != crate::i18n::current().code() {
            *listed = keymap(ui.ctx(), &self.hotkeys.overrides());
            *language = crate::i18n::current().code();
        }
        ShortcutsDialog::new(listed).options(options).show(ui, state);
        if !state.is_open() {
            self.shortcuts = None;
        }
    }
}
