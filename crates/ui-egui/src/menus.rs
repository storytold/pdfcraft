//! The menus: one definition ([`PdfCraftApp::menu_bar`]) for the native macOS menu bar and the
//! in-window bar on Windows, Linux and the web, laid out for each platform by craft-menu.
//!
//! Items run registry commands (`pdfcraft_engine::commands`) by id, with the registry's label and
//! shortcut, so a menu click and its shortcut run the same command. A few items have menu-only
//! ids: the zoom keys the document view handles itself, the side panel choices, the clipboard
//! keys, the recent files and the open documents. Each is a command of the app's catalog
//! (`commands::catalog`), fired once per click, whichever bar it came from.

use craft::keymap::{Key, Mods};
use craft::menu::{Chord, CommandRef, Document, Gate, Item, ItemRole, ItemState, Layout, LayoutOptions, Menu, MenuBar, MenuRole, Node, Target};
use craft::ui::runtime::commands::{FireSource, fire, resolve};
use pdfcraft_engine::catalog::{Availability, TOOL_GROUPS};
use pdfcraft_engine::commands::{self, Shortcut};

use crate::{PdfCraftApp, RightPanel};

pub(super) mod tab_context;

/// The app's name in the menus the layouts write (About, Hide, Quit).
pub(crate) const APP_NAME: &str = "PdfCraft";

/// Menu-only commands. The registry's commands keep their own ids.
pub(crate) const CUT: &str = "edit.cut";
pub(crate) const PASTE: &str = "edit.paste";
pub(crate) const DELETE: &str = "edit.delete";
pub(crate) const SELECT_ALL: &str = "edit.select_all";
pub(crate) const QUIT: &str = "app.quit";
pub(crate) const NO_RECENT: &str = "file.no_recent";
/// An open document in the Window menu, `{"index": n}` in the tab strip.
pub(crate) const DOCUMENT: &str = "window.document";
/// A side panel, `{"panel": name}` ([`PANELS`]).
pub(crate) const PANEL: &str = "view.panel";
const ACTUAL_SIZE: &str = "view.zoom.actual_size";
const PAGE_LEVEL: &str = "view.zoom.page_level";
const FIT_WIDTH: &str = "view.zoom.fit_width";
const FIT_HEIGHT: &str = "view.zoom.fit_height";
const ZOOM_IN: &str = "view.zoom.in";
const ZOOM_OUT: &str = "view.zoom.out";
const ROTATE_CW: &str = "view.rotate.cw";
const ROTATE_CCW: &str = "view.rotate.ccw";

/// The menu-only items: id, English label and the shortcut shown (the keys stay with the view). The
/// zoom and rotate ids are registry commands; only Fit to height has no registry row.
pub(crate) const EXTRA: &[(&str, &str, Option<Shortcut>)] = &[
    (QUIT, "Quit", Some(Shortcut::cmd("Q"))),
    (CUT, "Cut", Some(Shortcut::cmd("X"))),
    (PASTE, "Paste", Some(Shortcut::cmd("V"))),
    (DELETE, "Delete", Some(Shortcut { command: false, shift: false, mac_ctrl: false, key: "Delete" })),
    (SELECT_ALL, "Select all", Some(crate::commands::SELECT_ALL)),
    (NO_RECENT, "No recent files", None),
    (FIT_HEIGHT, "Fit to height", None),
];

/// View ▸ Side panels: the panel, its id in [`PANEL`] commands and its English label.
pub(crate) const PANELS: &[(RightPanel, &str, &str)] = &[
    (RightPanel::Comments, "comments", "Comments"),
    (RightPanel::Bookmarks, "bookmarks", "Bookmarks"),
    (RightPanel::Pages, "pages", "Pages"),
    (RightPanel::Fields, "fields", "Fields"),
    (RightPanel::Layers, "layers", "Layers"),
    (RightPanel::Attachments, "attachments", "Attachments"),
    (RightPanel::Signatures, "signatures", "Signatures"),
    (RightPanel::Accessibility, "accessibility", "Accessibility Checker"),
    (RightPanel::Tags, "tags", "Tags"),
    (RightPanel::Search, "search", "Search"),
    (RightPanel::Compare, "compare", "Compare"),
    (RightPanel::Properties, "properties", "Properties"),
];

/// The English titles of the menus and submenus, for the bar's mnemonics in languages whose
/// labels have no ASCII letter.
const TITLES: &[&str] = &[
    "File",
    "Edit",
    "View",
    "Pages",
    "Sign",
    "Window",
    "Help",
    "Open Recent",
    "Create",
    "Export",
    "Protect",
    "Zoom",
    "Rotate view",
    "Page navigation",
    "Page display",
    "Show/Hide",
    "Side panels",
    "Display theme",
    "Tools",
    "Fill & Sign",
];

/// Separator.
const SEP: &str = "---";

/// The File menu in Acrobat's sections: open and create (Create follows Pin folder); save; reduce,
/// optimize and export, then Protect; revert and close; properties (with Word count, which Acrobat
/// lacks); print.
const FILE: &[&str] = &[
    "file.open",
    "file.open_recent",
    "file.pin_folder",
    SEP,
    "file.save",
    "file.save_as",
    SEP,
    "optimize.reduce",
    "optimize.advanced",
    SEP,
    "file.revert",
    "file.close",
    "file.close_all",
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    "file.detach_tab",
    SEP,
    "file.properties",
    "file.word_count",
    SEP,
    "print.dialog",
    QUIT,
];
/// File ▸ Create in Acrobat's groups: PDFs from a source, PDFs from several files, a blank page.
const CREATE: &[&str] =
    &["create.file", "create.images", "create.clipboard", SEP, "page.combine", "create.multiple", "create.multiple_separate", SEP, "create.blank"];
/// File ▸ Export in Acrobat's order: Word, PowerPoint, image and HTML; the other formats; the
/// document's images.
const EXPORT: &[&str] = &["export.docx", "export.pptx", "export.image", "export.html", SEP, "export.rtf", "export.text", SEP, "export.all_images"];
const PROTECT: &[&str] = &["protect.password", "protect.remove", "protect.unlock", SEP, "protect.properties"];
/// The Edit menu in Acrobat's sections: undo; Cut, Copy, Paste, Delete and Select all (then
/// Pages); column select and snapshot, where Acrobat has Take a Snapshot; changing content; search;
/// preferences.
const EDIT: &[&str] = &[
    "edit.undo",
    "edit.redo",
    SEP,
    CUT,
    "edit.copy",
    PASTE,
    DELETE,
    SELECT_ALL,
    SEP,
    "comment.copy",
    "comment.paste",
    SEP,
    "edit.column_select",
    "edit.snapshot",
    SEP,
    "edit.attach",
    "form.clear",
    SEP,
    "edit.find",
    "edit.replace",
    "edit.advanced_search",
    SEP,
    "app.preferences",
];
const ZOOM: &[&str] = &[ACTUAL_SIZE, PAGE_LEVEL, FIT_WIDTH, FIT_HEIGHT, "view.fit_visible", SEP, ZOOM_IN, ZOOM_OUT, SEP, "view.marquee_zoom"];
const NAVIGATION: &[&str] = &["view.focus_page_input", SEP, "view.previous_view", "view.next_view"];
const DISPLAY: &[&str] = &[
    "view.layout.single",
    "view.layout.two_up",
    SEP,
    "view.continuous",
    "view.page_gaps",
    "view.layout.cover",
    SEP,
    "view.fit_width_scrolling",
    "view.fit_one_page",
];
const THEMES: &[&str] = &["view.theme.system", "view.theme.light", "view.theme.dark"];
const SHOW_HIDE: &[&str] = &["view.rulers"];
const PANES: &[&str] = &["view.side_panel", "view.tools_pane", "view.split"];
const PANE_COMMANDS: &[&str] = &["comment.list", "form.fields", "ui.dock.reset"];
const MODES: &[&str] = &["view.full_screen", "view.full_screen_with_menu_bar", "view.read_mode", crate::viewer_prefs::TOGGLE];
const PAGES: &[&str] = &[
    "page.organize",
    SEP,
    "page.insert_blank",
    "page.insert",
    "page.replace",
    "page.extract",
    "page.split",
    "page.duplicate_before",
    "page.duplicate",
    "page.delete",
    SEP,
    "page.rotate",
    "page.rotate_ccw",
    "page.rotate_dialog",
    "page.reverse",
    SEP,
    "page.crop",
    "page.boxes",
    "page.scale",
    "page.number",
    "page.properties",
    SEP,
    "bookmark.add",
    "bookmark.from_structure",
    "bookmark.from_text_styles",
];
/// Sign ▸ Fill & Sign, with the short labels of the Fill & Sign toolbar.
const FILL: &[(&str, &str)] = &[
    ("sign.fill.text", "Add text"),
    ("sign.fill.check", "Checkmark"),
    ("sign.fill.cross", "Cross"),
    ("sign.fill.dot", "Dot"),
    ("sign.fill.line", "Line"),
    ("sign.fill.date", "Date"),
    ("sign.fill.signature", "Signature"),
    ("sign.fill.initials", "Initials"),
];
const SIGN: &[&str] = &[
    SEP,
    "sign.fill.signature.change",
    "sign.fill.initials.change",
    "sign.fill.signature.remove",
    "sign.fill.initials.remove",
    SEP,
    "sign.digital",
    "sign.certify",
    "sign.certify_invisible",
    "form.add.signature",
    SEP,
    "sign.validate",
    "sign.panel",
];
const WINDOW: &[&str] = &["view.next_tab", "view.previous_tab"];
const HELP: &[&str] =
    &["help.shortcuts", SEP, "help.app_page", "help.github", "help.website", "help.discord", SEP, "help.check_updates", SEP, "help.about"];

/// Where the menu bar lists command `id`: the English titles of its menu and submenu, top menu first,
/// as [`MenuBar`] builds them. The shortcuts window groups its rows by them. `None` for a command
/// the bar lists by something other than its id (tools, documents, side panels) or not at all.
pub(crate) fn menu_path(id: &str) -> Option<&'static [&'static str]> {
    const PLACES: &[(&[&str], &[&str])] = &[
        (FILE, &["File"]),
        (CREATE, &["File", "Create"]),
        (EXPORT, &["File", "Export"]),
        (PROTECT, &["File", "Protect"]),
        (EDIT, &["Edit"]),
        (PAGES, &["Edit", "Pages"]),
        (SIGN, &["Sign"]),
        (WINDOW, &["Window"]),
        (HELP, &["Help"]),
        (ZOOM, &["View", "Zoom"]),
        (&[ROTATE_CW, ROTATE_CCW], &["View", "Rotate view"]),
        (NAVIGATION, &["View", "Page navigation"]),
        (DISPLAY, &["View", "Page display"]),
        (PANES, &["View"]),
        (PANE_COMMANDS, &["View"]),
        (MODES, &["View"]),
        (THEMES, &["View", "Display theme"]),
        (&["view.palette"], &["View"]),
    ];
    if id == SEP {
        return None;
    }
    if FILL.iter().any(|(fill, _)| *fill == id) {
        return Some(&["Sign", "Fill & Sign"]);
    }
    PLACES.iter().find(|(ids, _)| ids.contains(&id)).map(|(_, path)| *path)
}

/// A registry shortcut as a craft-keymap chord: `command` is ⌘ (Ctrl elsewhere) and `mac_ctrl`
/// the Control key on macOS. `None` for a key craft-keymap doesn't name.
pub(crate) fn chord(s: Shortcut) -> Option<Chord> {
    let key = Key::parse(s.key)?;
    Some(Chord::new(Mods { cmd: s.command, ctrl: s.mac_ctrl, alt: false, shift: s.shift }, key))
}

/// The shortcut a menu-only item shows and binds. Quit has ⌘Q on macOS and Ctrl+Q on Linux; Exit on Windows
/// (`windows`) has no shortcut (#9227).
pub(crate) fn extra_shortcut(id: &str, shortcut: Option<Shortcut>, windows: bool) -> Option<Shortcut> {
    if id == QUIT && windows { None } else { shortcut }
}

fn extra(id: &str) -> Option<&'static (&'static str, &'static str, Option<Shortcut>)> {
    EXTRA.iter().find(|(e, ..)| *e == id)
}

/// The English label of an item's command, for the bar's mnemonics.
fn english_label(command: &CommandRef) -> Option<String> {
    if let Some(spec) = commands::command(&command.id) {
        return Some(spec.label.to_owned());
    }
    if let Some((_, label, _)) = extra(&command.id) {
        return Some((*label).to_owned());
    }
    FILL.iter().find(|(id, _)| *id == command.id).map(|(_, label)| (*label).to_owned())
}

/// Puts the English names on the menu model, for the bar's mnemonics and the Help search.
fn name_in_english(nodes: &mut [Node]) {
    for node in nodes {
        match node {
            Node::Item(item) => item.english = english_label(&item.command),
            Node::Submenu { label, english, children, .. } => {
                *english = TITLES.iter().find(|t| tl!(t) == label.as_str()).map(|t| (*t).to_owned());
                name_in_english(children);
            }
            _ => {}
        }
    }
}

fn translate(english: &'static str) -> String {
    tl!(english).to_owned()
}

/// The layouts' own labels (About, Quit, Window…) through the app's translations.
pub(crate) fn layout_options() -> LayoutOptions<'static> {
    LayoutOptions::new(APP_NAME).label(&translate)
}

/// The platform the window's shell runs on, for menus drawn in the window.
pub(crate) fn shell_target(ctx: &egui::Context) -> Target {
    Target::of_shell(&craft::ui::runtime::windows::WindowHost::of(ctx).shell())
}

/// Whether a dialog, a prompt or the command palette holds the window: the gate over the menu bar's
/// keys and the native menu. The command gate (`commands::catalog::command_input`) leaves the
/// palette out, so the palette lists and runs the commands as the window under it has them.
pub(crate) fn gated(app: &PdfCraftApp) -> bool {
    app.modal_open() || app.palette_open
}

/// Whether a text field has the keyboard: the one signal behind the Edit rows' state and the native
/// menu's gate. A text field only, as production's `text_edit_focused`: egui's keyboard focus alone is
/// also on an open menu's rows or a button, which would hand Edit ▸ Copy and Paste to them.
pub(crate) fn text_editing(ctx: &egui::Context) -> bool {
    craft::ui::runtime::windows::WindowHost::of(ctx).typing()
}

impl PdfCraftApp {
    /// The app's menus for this frame, before the platform layout: every item's label, shortcut,
    /// enabled and checked state follow the item's command (`commands::catalog::command_input`). A
    /// modal dialog doesn't grey anything here; the command gate there does.
    pub fn menu_bar(&self, ctx: &egui::Context) -> MenuBar {
        let mac = crate::commands::mac_shortcuts(ctx);
        let windows = crate::commands::windows_shortcuts(ctx);
        let mut used: Vec<&str> = Vec::new();
        let list = |ids: &[&'static str], used: &mut Vec<&'static str>| -> Vec<Node> {
            ids.iter()
                .filter(|&&id| id != "file.detach_tab" || self.managed_windows)
                .map(|&id| {
                    if id == SEP {
                        return Node::Separator;
                    }
                    used.push(id);
                    self.menu_item(id, None, mac, windows)
                })
                .collect()
        };
        let mut file = {
            let mut nodes = Vec::new();
            for node in list(FILE, &mut used) {
                // Open Recent is the live recent list; Create follows Pin folder, and Export and
                // Protect follow Optimize.
                let recent = matches!(&node, Node::Item(it) if it.command.id == "file.open_recent");
                if recent {
                    nodes.push(self.recent_menu(mac, windows));
                    continue;
                }
                let after = match &node {
                    Node::Item(it) => it.command.id.clone(),
                    _ => String::new(),
                };
                nodes.push(node);
                match after.as_str() {
                    "file.pin_folder" => nodes.push(Node::submenu(tl!("Create"), list(CREATE, &mut used))),
                    "optimize.advanced" => {
                        nodes.push(Node::submenu(tl!("Export"), list(EXPORT, &mut used)));
                        nodes.push(Node::Separator);
                        nodes.push(Node::submenu(tl!("Protect"), list(PROTECT, &mut used)));
                    }
                    _ => {}
                }
            }
            nodes
        };
        // Edit ▸ Pages follows Select All.
        let mut edit = Vec::new();
        for node in list(EDIT, &mut used) {
            let select_all = matches!(&node, Node::Item(it) if it.command.id == SELECT_ALL);
            edit.push(node);
            if select_all {
                edit.push(Node::submenu(tl!("Pages"), list(PAGES, &mut used)));
            }
        }
        let mut sign = vec![Node::submenu(
            tl!("Fill & Sign"),
            FILL.iter()
                .map(|&(id, label)| {
                    used.push(id);
                    self.menu_item(id, Some(tl!(label)), mac, windows)
                })
                .collect(),
        )];
        sign.extend(list(SIGN, &mut used));
        let window = list(WINDOW, &mut used);
        let mut help = list(HELP, &mut used);
        let mut view = vec![
            Node::submenu(tl!("Zoom"), list(ZOOM, &mut used)),
            Node::submenu(tl!("Rotate view"), list(&[ROTATE_CW, ROTATE_CCW], &mut used)),
            Node::submenu(tl!("Page navigation"), list(NAVIGATION, &mut used)),
            Node::submenu(tl!("Page display"), list(DISPLAY, &mut used)),
            Node::submenu(tl!("Show/Hide"), list(SHOW_HIDE, &mut used)),
            Node::Separator,
        ];
        view.extend(list(PANES, &mut used));
        view.push(Node::submenu(
            tl!("Side panels"),
            PANELS.iter().map(|(_, name, label)| Item::new(panel_command(name), tl!(label)).radio(false).into()).collect(),
        ));
        view.extend(list(PANE_COMMANDS, &mut used));
        view.push(Node::Separator);
        view.extend(list(MODES, &mut used));
        view.push(Node::submenu(tl!("Display theme"), list(THEMES, &mut used)));
        view.push(Node::Separator);
        view.push(Node::submenu(tl!("Tools"), self.tools_menu(&used, mac, windows)));
        view.extend(list(&["view.palette"], &mut used));
        for nodes in [&mut file, &mut edit, &mut view, &mut sign, &mut help] {
            craft::menu::tidy(nodes);
        }
        let mut bar = MenuBar::new(vec![
            Menu::new(tl!("File"), file).role(MenuRole::File),
            Menu::new(tl!("Edit"), edit).role(MenuRole::Edit),
            Menu::new(tl!("View"), view).role(MenuRole::View),
            Menu::new(tl!("Sign"), sign),
            Menu::new(tl!("Window"), window).role(MenuRole::Window),
            Menu::new(tl!("Help"), help).role(MenuRole::Help),
        ])
        .documents(self.menu_documents());
        for menu in &mut bar.menus {
            menu.english = TITLES.iter().find(|t| tl!(t) == menu.title.as_str()).map(|t| (*t).to_owned());
            name_in_english(&mut menu.children);
        }
        bar.tag_item(&CommandRef::new("help.about"), ItemRole::About);
        bar.tag_item(&CommandRef::new("app.preferences"), ItemRole::Settings);
        bar.tag_item(&CommandRef::new(QUIT), ItemRole::Quit);
        bar
    }

    /// One item: a registry command with its live label (Undo names the edit) and shortcut, or a
    /// menu-only one. Radio items get their kind here, their state from the command.
    fn menu_item(&self, id: &'static str, label: Option<&str>, mac: bool, windows: bool) -> Node {
        let (english, shortcut) = match commands::command(id) {
            Some(spec) => {
                let current = commands::current_label(spec, &self.session, self.active_ids().map(|(_, doc)| doc));
                (crate::i18n::menu_label(id, &current), spec.shortcut_for(mac).or((id == "edit.copy").then_some(crate::commands::COPY)))
            }
            None => match extra(id) {
                Some((_, label, shortcut)) => (tl!(label).to_owned(), extra_shortcut(id, *shortcut, windows)),
                None => (id.to_owned(), None),
            },
        };
        let mut item = Item::new(id, label.map_or(english, str::to_owned));
        if let Some(c) = shortcut.and_then(chord) {
            item = item.shortcut(c);
        }
        if matches!(id, "view.layout.single" | "view.layout.two_up") || THEMES.contains(&id) {
            item = item.radio(false);
        }
        item.into()
    }

    /// File ▸ Open Recent: the recent files, newest first, then Clear Recent Files.
    fn recent_menu(&self, mac: bool, windows: bool) -> Node {
        let mut items: Vec<Node> = self
            .recent
            .iter()
            .enumerate()
            .map(|(index, r)| Item::new(CommandRef::with_params("file.open_recent", serde_json::json!({ "index": index })), r.name.clone()).into())
            .collect();
        if items.is_empty() {
            items.push(self.menu_item(NO_RECENT, None, mac, windows));
        } else {
            items.push(Node::Separator);
            items.push(self.menu_item("file.clear_recent", Some(tl!("Clear Recent Files")), mac, windows));
        }
        let label = commands::command("file.open_recent").map_or("Open Recent", |c| c.label);
        Node::submenu(crate::i18n::menu_label("file.open_recent", label), items).enabled(!self.recent.is_empty())
    }

    /// View ▸ Tools: the All tools groups, each a submenu of its ready tools that no other menu
    /// lists, sections apart.
    fn tools_menu(&self, used: &[&str], mac: bool, windows: bool) -> Vec<Node> {
        TOOL_GROUPS
            .iter()
            .filter(|g| g.availability == Availability::Ready)
            .map(|group| {
                let mut nodes = Vec::new();
                let mut seen: Vec<&str> = Vec::new();
                for section in group.sections {
                    nodes.push(Node::Separator);
                    for tool in section.items.iter().filter(|t| t.availability == Availability::Ready) {
                        let actions: &[&'static str] = if tool.actions.is_empty() { std::slice::from_ref(&tool.command) } else { tool.actions };
                        for &id in actions {
                            if commands::command(id).is_none() || used.contains(&id) || seen.contains(&id) {
                                continue;
                            }
                            seen.push(id);
                            let label = if tool.actions.is_empty() { Some(tl!(tool.label)) } else { None };
                            nodes.push(self.menu_item(id, label, mac, windows));
                        }
                    }
                }
                Node::submenu(tl!(group.label), nodes)
            })
            .collect()
    }

    /// The open documents, in tab order, for the Window menu.
    fn menu_documents(&self) -> Vec<Document> {
        (0..self.views.len())
            .filter_map(|index| {
                let name = crate::canvas::tab_label(self, index)?;
                Some(Document::new(CommandRef::with_params(DOCUMENT, serde_json::json!({ "index": index })), name).active(self.active == Some(index)))
            })
            .collect()
    }

    /// The native macOS bar's layout with the state AppKit shows: each item's enabled and checked
    /// state is its command's, read from the board. The one reader of command state for the native
    /// bar.
    pub(crate) fn native_bar(&self, ctx: &egui::Context) -> Layout {
        let mut menu = self.menu_bar(ctx);
        // AppKit lists each native window under the main pane's tab title.
        // Leave the other tabs in the menu so they can still be selected.
        if self.managed_windows
            && let Some(front) = self.pane_front(crate::panes::Place::Main)
            && let Some(document) = menu.documents.iter_mut().find(|document| param_index(&document.command) == Some(front))
        {
            document.hidden = true;
        }
        let mut layout = craft::menu::mac_layout(&menu, &layout_options());
        // mac_layout places Quit directly in the App menu.
        for node in layout.bar.menus.iter_mut().flat_map(|menu| &mut menu.children) {
            if let Node::Item(item) = node
                && item.command.id == QUIT
            {
                // AppKit sends ⌘Q to the Quit command hook even without a painted window.
                item.layout_shortcut = true;
                break;
            }
        }
        let mut bar = craft::ui::contract::Tracked::new(std::mem::take(&mut layout.bar));
        craft::menu::apply_state(&mut bar, |command| {
            let resolved = resolve(ctx, command.clone());
            ItemState::default().enabled(resolved.enabled).checked(resolved.checked)
        });
        layout.bar = bar.into_inner();
        layout
    }

    /// The menu bar drawn in the window (Windows, Linux, the web, and macOS when the native one
    /// couldn't be installed), where the top bar starts. A chosen command fires through the board.
    pub(crate) fn menu_bar_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let target = shell_target(&ctx);
        let bar = craft::menu::layout(&self.menu_bar(&ctx), target, &layout_options()).bar;
        let modal = gated(self);
        if *self.window_menu_bar != bar {
            *self.window_menu_bar = bar;
        }
        craft::menu::MenuBarUi::new(&self.window_menu_bar).target(target).keyboard(!modal).icons(false).compact(true).show(ui);
    }

    pub(crate) fn has_native_menu(&self) -> bool {
        self.native_menu_available || self.native_menu.is_some()
    }

    /// Install the native menu bar (macOS), once, from the eframe app creator. `false` when
    /// AppKit refused it: the in-window bar stays.
    #[cfg(target_os = "macos")]
    pub fn install_native_menu(&mut self, ctx: &egui::Context) -> bool {
        crate::i18n::set_current(crate::i18n::Lang::from_pref(&self.language));
        let bar = self.native_bar(ctx).bar;
        // Document tabs are listed by the app; AppKit also lists the native document windows.
        self.native_menu = craft::menu::mac::install_with(ctx, &bar, craft::menu::mac::MacOptions::default());
        if let Some(menu) = self.native_menu.as_mut() {
            let ctx = ctx.clone();
            menu.on_command(Box::new(move |command| native_menu_command(&ctx, command)));
        }
        self.native_menu_available = self.native_menu.is_some();
        self.native_menu.is_some()
    }
}

/// eframe can be running logic without painting. Quit uses the Apple Quit
/// event's save guards directly. Other clicks remain queued for the normal
/// menu path, which needs one painted pass even if all windows are hidden.
#[cfg(any(target_os = "macos", all(test, not(target_arch = "wasm32"))))]
fn native_menu_command(ctx: &egui::Context, command: &CommandRef) -> bool {
    if command.id == QUIT {
        crate::tab_windows::request_application_quit(ctx);
        return true;
    }
    ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::RequestPaintWhileHidden);
    false
}

/// The native menu's per-frame turn: its gate, its clicks fired as commands, then its bar brought in
/// step with the app, last, after this frame's changes.
pub(crate) fn frame(app: &mut PdfCraftApp, ctx: &egui::Context) {
    if app.native_menu.is_none() {
        return;
    }
    let gate = Gate::default().modal(gated(app)).text_editing(text_editing(ctx));
    let clicks = app.native_menu.as_mut().map(|native| {
        // The menu events since the last frame, before the gate as craft-menu asks: clicks wait
        // for `take_clicks`, key equivalents become the key presses they were.
        native.poll(ctx);
        native.set_gate(gate);
        native.take_clicks(ctx)
    });
    for command in clicks.unwrap_or_default() {
        fire(ctx, command, FireSource::Menu);
    }
    // The layout is built every frame from the commands' state; keyed on its bar, the native menus are laid out
    // again only when that changed (or a menu event flipped an item).
    let layout = app.native_bar(ctx);
    let key = layout.bar.clone();
    if let Some(native) = app.native_menu.as_mut() {
        for clash in native.sync_with(&key, move || layout) {
            log::info!("menu shortcut {:?} kept by {} over {} ({})", clash.shortcut, clash.command.id, clash.system, clash.resolution);
        }
    }
}

/// A command's `{"index": n}` parameter.
pub(crate) fn param_index(command: &CommandRef) -> Option<usize> {
    command.params.get("index").and_then(serde_json::Value::as_u64).and_then(|i| usize::try_from(i).ok())
}

/// The command board keys states by id. Each panel needs its own id so its mark, hint and checked state stay independent.
pub(crate) fn panel_command(name: &str) -> CommandRef {
    CommandRef::new(format!("{PANEL}.{name}"))
}

/// Recognizes the panel commands and saved bindings using the older parameterized form.
pub(crate) fn is_panel_command(id: &str) -> bool {
    id == PANEL || id.starts_with("view.panel.")
}

/// The side panel a command names.
pub(crate) fn panel(command: &CommandRef) -> Option<RightPanel> {
    let name = if command.id == PANEL { command.params.get("panel")?.as_str()? } else { command.id.strip_prefix("view.panel.")? };
    PANELS.iter().find(|(_, n, _)| *n == name).map(|(p, ..)| *p)
}

#[cfg(test)]
mod tests {
    use craft::menu::Builtin;

    use super::*;

    const PDF: &[u8] = include_bytes!("../tests/data/form.pdf");

    fn app(docs: &[&str]) -> (PdfCraftApp, egui::Context) {
        let mut app = PdfCraftApp::for_unit_tests();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        for name in docs {
            app.open_bytes(&egui::Context::default(), name, None, PDF.to_vec()).unwrap();
        }
        (app, egui::Context::default())
    }

    fn linux(app: &PdfCraftApp, ctx: &egui::Context) -> MenuBar {
        craft::menu::layout(&app.menu_bar(ctx), Target::Linux, &layout_options()).bar
    }

    fn item<'b>(bar: &'b MenuBar, command: &CommandRef) -> &'b Item {
        bar.find(command).unwrap_or_else(|| panic!("{} is in the menus", command.key()))
    }

    #[test]
    fn every_menu_command_is_listed_once_with_its_shortcut() {
        let (mut app, ctx) = app(&["a.pdf"]);
        let detach = CommandRef::new("file.detach_tab");
        assert!(linux(&app, &ctx).find(&detach).is_none(), "a single-window app does not offer tab tear-off");
        app.managed_windows = true;
        let bar = linux(&app, &ctx);
        let items = bar.items();
        let mut keys: Vec<String> = items.iter().map(|it| it.command.key()).collect();
        keys.sort();
        let count = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), count, "no command is listed twice");
        for spec in commands::COMMANDS.iter().filter(|s| s.menu.is_some()) {
            if spec.id == "file.open_recent" {
                continue; // A submenu of the recent files.
            }
            let it = item(&bar, &CommandRef::new(spec.id));
            let shortcut = spec.shortcut_for(crate::commands::mac_shortcuts(&ctx)).or((spec.id == "edit.copy").then_some(crate::commands::COPY));
            assert_eq!(it.shortcut, shortcut.and_then(chord), "{} has its registry shortcut", spec.id);
        }
        // Every item runs a registry command or one of the menu's own.
        for it in items {
            let id = it.command.id.as_str();
            assert!(
                commands::command(id).is_some()
                    || extra(id).is_some()
                    || panel(&it.command).is_some()
                    || id == DOCUMENT
                    || Builtin::of(&it.command).is_some(),
                "{id} runs something"
            );
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_quit_is_handled_without_a_ui_pass() {
        let (mut app, ctx) = app(&["a.pdf"]);
        let quit = CommandRef::new(QUIT);
        assert!(app.native_bar(&ctx).bar.find(&quit).unwrap().layout_shortcut);
        let requested = egui::Id::unique("pdfcraft-application-quit");
        assert!(native_menu_command(&ctx, &quit));
        assert_eq!(ctx.data(|data| data.get_temp::<bool>(requested)), Some(true));

        PdfCraftApp::install_runtime(&ctx);
        let doc = app.active_ids().unwrap().1;
        app.session.apply(doc, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
        let mut host = crate::tab_windows::NativeWindows::new(app);
        let mut frame = eframe::Frame::_new_kittest();
        let mut input = egui::RawInput::default();
        input.viewports.entry(egui::ViewportId::ROOT).or_default().minimized = Some(true);
        let _ = ctx.run_logic(&input, |ctx| eframe::App::logic(&mut host, ctx, &mut frame));
        assert!(host.root_mut().quitting(), "Quit reached the save guard without painting");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_native_open_click_requests_one_hidden_pass_and_stays_queued() {
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        let root = egui::ViewportId::ROOT;
        input.viewports.entry(root).or_default().minimized = Some(true);

        assert!(!native_menu_command(&ctx, &CommandRef::new("file.open")));
        let output = ctx.run_logic(&input, |_| {});
        assert!(matches!(output.viewport_commands[&root].as_slice(), [egui::ViewportCommand::RequestPaintWhileHidden]));
        assert!(ctx.run_logic(&input, |_| {}).viewport_commands.is_empty());
    }

    #[test]
    fn native_window_menu_keeps_other_tabs_but_omits_the_window_title_tab() {
        let (mut app, ctx) = app(&["a.pdf", "b.pdf"]);
        app.managed_windows = true;
        let front = app.pane_front(crate::panes::Place::Main).unwrap();
        let other = if front == 0 { 1 } else { 0 };
        let command = |index| CommandRef::with_params(DOCUMENT, serde_json::json!({ "index": index }));
        let native = app.native_bar(&ctx).bar;
        assert!(native.find(&command(front)).is_none());
        assert!(native.find(&command(other)).is_some());
        assert!(linux(&app, &ctx).find(&command(front)).is_some());
    }

    /// A menu's items as command ids in sections (split at separators); a submenu is `>Label`.
    fn sections(nodes: &[Node]) -> Vec<Vec<String>> {
        let mut out = vec![Vec::new()];
        for node in nodes {
            let id = match node {
                Node::Separator => {
                    out.push(Vec::new());
                    continue;
                }
                Node::Item(it) => it.command.id.clone(),
                Node::Submenu { label, .. } => format!(">{label}"),
                Node::Standard { label, .. } => label.clone(),
                _ => continue,
            };
            if let Some(section) = out.last_mut() {
                section.push(id);
            }
        }
        out
    }

    fn submenu<'n>(nodes: &'n [Node], name: &str) -> &'n [Node] {
        nodes
            .iter()
            .find_map(|n| match n {
                Node::Submenu { label, children, .. } if label == name => Some(children.as_slice()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{name} is a submenu"))
    }

    #[test]
    fn file_and_edit_follow_acrobats_sections() {
        let (app, ctx) = app(&["a.pdf"]);
        let bar = app.menu_bar(&ctx);
        let file = &bar.menu(MenuRole::File).unwrap().children;
        let recent = format!(">{}", commands::command("file.open_recent").unwrap().label);
        assert_eq!(
            sections(file),
            [
                vec!["file.open", recent.as_str(), "file.pin_folder", ">Create"],
                vec!["file.save", "file.save_as"],
                vec!["optimize.reduce", "optimize.advanced", ">Export"],
                vec![">Protect"],
                vec!["file.revert", "file.close", "file.close_all"],
                vec!["file.properties", "file.word_count"],
                vec!["print.dialog", QUIT],
            ]
        );
        assert_eq!(
            sections(submenu(file, "Create")),
            [
                vec!["create.file", "create.images", "create.clipboard"],
                vec!["page.combine", "create.multiple", "create.multiple_separate"],
                vec!["create.blank"],
            ]
        );
        assert_eq!(
            sections(submenu(file, "Export")),
            [vec!["export.docx", "export.pptx", "export.image", "export.html"], vec!["export.rtf", "export.text"], vec!["export.all_images"]]
        );
        assert_eq!(
            sections(&bar.menu(MenuRole::Edit).unwrap().children),
            [
                vec!["edit.undo", "edit.redo"],
                vec![CUT, "edit.copy", PASTE, DELETE, SELECT_ALL, ">Pages"],
                vec!["comment.copy", "comment.paste"],
                vec!["edit.column_select", "edit.snapshot"],
                vec!["edit.attach", "form.clear"],
                vec!["edit.find", "edit.replace", "edit.advanced_search"],
                vec!["app.preferences"],
            ]
        );
    }

    #[test]
    fn recent_files_and_open_documents_are_listed_once_each() {
        let (mut app, ctx) = app(&["a.pdf", "b.pdf"]);
        app.recent = ["one.pdf", "two.pdf"].map(|n| crate::RecentFile { name: n.into(), path: format!("/nowhere/{n}"), pages: 1, size: 0 }).into();
        let bar = linux(&app, &ctx);
        for (i, name) in ["one.pdf", "two.pdf"].into_iter().enumerate() {
            assert_eq!(item(&bar, &CommandRef::with_params("file.open_recent", serde_json::json!({ "index": i }))).label, name);
        }
        let window = bar.menu(MenuRole::Window).unwrap();
        let documents: Vec<&str> = window
            .children
            .iter()
            .filter_map(|n| match n {
                Node::Item(it) if it.command.id == DOCUMENT => Some(it.label.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(documents, ["a.pdf", "b.pdf"], "each open document once, in tab order");
        // The macOS layout lists them once too.
        let mac = craft::menu::mac_layout(&app.menu_bar(&ctx), &layout_options()).bar;
        let listed = mac.items().iter().filter(|it| it.command.id == DOCUMENT).count();
        assert_eq!(listed, 2);
        app.recent.clear();
        let bar = linux(&app, &ctx);
        assert!(bar.find(&CommandRef::new(NO_RECENT)).is_some(), "an empty list shows a placeholder");
        assert!(bar.find(&CommandRef::new("file.clear_recent")).is_none());
    }
    /// #9227: File > Exit on Windows shows no shortcut and binds none; Linux and macOS keep the registry's Quit shortcut.
    #[test]
    fn exit_has_no_shortcut_on_windows_only() {
        let (app, ctx) = app(&["a.pdf"]);
        let quit = CommandRef::new(QUIT);
        ctx.set_os(egui::os::OperatingSystem::Windows);
        let windows = craft::menu::layout(&app.menu_bar(&ctx), Target::Windows, &layout_options()).bar;
        assert_eq!(item(&windows, &quit).shortcut, None, "Exit shows no shortcut on Windows");
        ctx.set_os(egui::os::OperatingSystem::Nix);
        let linux = craft::menu::layout(&app.menu_bar(&ctx), Target::Linux, &layout_options()).bar;
        let expected = extra(QUIT).and_then(|(_, _, s)| s.and_then(chord));
        assert!(expected.is_some(), "the registry gives Quit a shortcut");
        assert_eq!(item(&linux, &quit).shortcut, expected, "Quit keeps the registry's shortcut on Linux");
        ctx.set_os(egui::os::OperatingSystem::Mac);
        let mac = craft::menu::mac_layout(&app.menu_bar(&ctx), &layout_options()).bar;
        assert_eq!(item(&mac, &quit).shortcut, expected, "Quit keeps the registry's shortcut on macOS");
    }
}
