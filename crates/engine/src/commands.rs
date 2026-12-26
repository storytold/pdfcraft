//! The command registry: every user-facing action, by id (architecture §4, "everything is a
//! command").
//!
//! Menus, keyboard shortcuts, the ⌘K palette and automation (CLI `run`, the control channel and
//! MCP later) all go through this table. A frontend implements *what* each id does. The registry
//! says what it is called, where it appears, which key runs it, and when it is enabled, so that
//! every surface agrees.
//!
//! View-local keys (zoom, page navigation, find-next) stay with the document view. They act on
//! view state, not on the document.

use crate::{DocId, Session};

/// When a command can run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Needs {
    /// Always.
    Nothing,
    /// A document is open.
    Document,
    /// The open document's security allows page changes (insert, delete, rotate…).
    Assembly,
    /// The open document's security allows taking pages out into new files (extract, split).
    PageExtraction,
    /// The open document's security allows content and metadata changes.
    Modification,
    /// The open document's security allows adding and changing comments.
    Annotate,
    /// The open document's security allows content changes and comment changes both.
    ModifyAndAnnotate,
    /// The open document's security allows copying text and images out of it.
    Copying,
    /// The open document's security allows printing (low resolution counts).
    Printing,
    /// The document has form fields and its security allows filling them in.
    FillForms,
    /// The document has comments and allows changes.
    HasComments,
    /// Comments that may be exported: exporting copies them out of the document.
    HasCommentsCopying,
    /// The document has form fields and allows changes.
    HasFields,
    /// Form data that may be exported: exporting copies it out of the document.
    HasFieldsCopying,
    /// The document's security allows some import: comments or changes (ISO 32000-2 Table 22,
    /// bits 6 or 4), or filling in form fields (bit 9) where it has fields or an XFA form to take
    /// the values. What the file brings in is checked once it is read.
    Import,
    /// The document has form fields and its security allows filling them in or changing the
    /// document, so an import can bring in their values.
    ImportFields,
    /// The document has redaction marks and allows changes.
    HasRedactions,
    /// The document has page marks of this kind and allows changes.
    Marks(crate::MarkKind),
    /// The document's security may be changed (owner, or nothing restricted), or would be
    /// once its permissions password is entered.
    Security,
    /// The document is protected and its security may be removed (perhaps after entering
    /// its permissions password).
    ProtectedSecurity,
    /// The document's restrictions can be lifted with its permissions password.
    Unlock,
    /// There is something to undo.
    Undo,
    /// There is something to redo.
    Redo,
    /// A document is open in two-page view. The engine has no views, so it checks the
    /// document and the frontend checks the view.
    TwoPageView,
}

/// A keyboard shortcut. `command` is ⌘ on macOS and Ctrl elsewhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Shortcut {
    pub command: bool,
    pub shift: bool,
    /// ⌃ on macOS (in addition to ⌘); unused elsewhere.
    pub mac_ctrl: bool,
    /// Key name: a letter, a digit, punctuation such as `,`, or `Delete`.
    pub key: &'static str,
}

impl Shortcut {
    /// ⌘ (Ctrl elsewhere) and `key`.
    pub const fn cmd(key: &'static str) -> Self {
        Self { command: true, shift: false, mac_ctrl: false, key }
    }

    /// ⇧⌘ (Ctrl+Shift elsewhere) and `key`.
    pub const fn cmd_shift(key: &'static str) -> Self {
        Self { command: true, shift: true, mac_ctrl: false, key }
    }

    /// The command modifier on its own, for text such as "⌘-scroll" / "Ctrl-scroll".
    pub fn command_name(mac: bool) -> &'static str {
        if mac { "⌘" } else { "Ctrl" }
    }

    /// How the shortcut is written in menus: `⇧⌘S` on macOS, `Ctrl+Shift+S` elsewhere.
    pub fn label(&self, mac: bool) -> String {
        if mac {
            let mut s = String::new();
            if self.mac_ctrl {
                s.push('⌃');
            }
            if self.shift {
                s.push('⇧');
            }
            if self.command {
                s.push('⌘');
            }
            s.push_str(self.key);
            s
        } else {
            let mut parts = Vec::new();
            if self.command || self.mac_ctrl {
                parts.push("Ctrl");
            }
            if self.shift {
                parts.push("Shift");
            }
            parts.push(self.key);
            parts.join("+")
        }
    }

    /// Number of modifiers (more specific shortcuts are matched first).
    pub fn modifier_count(&self) -> usize {
        usize::from(self.command) + usize::from(self.shift) + usize::from(self.mac_ctrl)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CommandSpec {
    pub id: &'static str,
    pub label: &'static str,
    /// Top-level menu it appears in (`File`, `Edit`, `View`, `Pages`, `Help`), if any.
    pub menu: Option<&'static str>,
    shortcut: Option<Shortcut>,
    shortcut_on_mac: bool,
    pub needs: Needs,
    /// The shortcut also works while a text field has focus.
    pub in_text: bool,
    /// Icon name for palettes and toolbars: a name of the UI catalogue, or one of the app's own set.
    pub icon: &'static str,
}

impl CommandSpec {
    /// The binding for this platform. A command can leave a macOS system shortcut unbound.
    pub const fn shortcut_for(&self, mac: bool) -> Option<Shortcut> {
        if mac && !self.shortcut_on_mac { None } else { self.shortcut }
    }
}

const fn c(
    id: &'static str,
    label: &'static str,
    menu: Option<&'static str>,
    shortcut: Option<Shortcut>,
    needs: Needs,
    icon: &'static str,
) -> CommandSpec {
    CommandSpec { id, label, menu, shortcut, shortcut_on_mac: true, needs, in_text: true, icon }
}

/// Like `c`, but the shortcut is left to text fields while one has focus (⌘Z, ⌘A…).
const fn ct(
    id: &'static str,
    label: &'static str,
    menu: Option<&'static str>,
    shortcut: Option<Shortcut>,
    needs: Needs,
    icon: &'static str,
) -> CommandSpec {
    CommandSpec { id, label, menu, shortcut, shortcut_on_mac: true, needs, in_text: false, icon }
}

use Needs::*;

const FILE: Option<&str> = Some("File");
const EDIT: Option<&str> = Some("Edit");
const VIEW: Option<&str> = Some("View");
const PAGES: Option<&str> = Some("Pages");
const HELP: Option<&str> = Some("Help");

/// Every command, in menu order.
pub const COMMANDS: &[CommandSpec] = &[
    // The tools' bare-key chords: V selects, H pans.
    c("view.select_tool", "Select", None, Some(Shortcut { command: false, shift: false, mac_ctrl: false, key: "V" }), Document, "mouse_pointer_2"),
    c("view.hand_tool", "Hand", None, Some(Shortcut { command: false, shift: false, mac_ctrl: false, key: "H" }), Document, "hand"),
    c("file.open", "Open…", FILE, Some(Shortcut::cmd("O")), Nothing, "folder_open"),
    c("file.open_recent", "Open Recent", FILE, None, Nothing, "clock"),
    // Shown at the foot of File ▸ Open Recent and on Home, not as its own File menu item.
    c("file.clear_recent", "Clear Recent Files", None, None, Nothing, "trash-2"),
    c("file.pin_folder", "Pin folder to Home…", FILE, None, Nothing, "folder-plus"),
    c("create.blank", "New blank PDF", FILE, None, Nothing, "file-plus-2"),
    c("measure.distance", "Measure distance", None, None, Annotate, "ruler"),
    c("measure.perimeter", "Measure perimeter", None, None, Annotate, "ruler"),
    c("measure.area", "Measure area", None, None, Annotate, "ruler"),
    c("measure.scale", "Set measurement scale", None, None, Annotate, "ruler"),
    c("measure.info", "Measurement information", None, None, Document, "ruler"),
    c("measure.snap", "Measurement snapping", None, None, Document, "ruler"),
    c("measure.export", "Export measurements as CSV", None, None, Document, "file-output"),
    c("page.copy", "Copy pages", None, None, Document, "copy"),
    c("page.cut", "Cut pages", None, None, Assembly, "scissors"),
    c("page.paste", "Paste pages", None, None, Assembly, "clipboard-paste"),
    c("create.file", "Create PDF from file…", FILE, None, Nothing, "file-input"),
    c("create.multiple", "Create PDF from multiple files…", FILE, None, Nothing, "files"),
    c("create.multiple_separate", "Create separate PDFs…", FILE, None, Nothing, "files"),
    c("create.images", "Create PDF from images…", FILE, None, Nothing, "image"),
    c("create.clipboard", "Create PDF from clipboard", FILE, None, Nothing, "copy-plus"),
    c("page.combine", "Combine files…", FILE, None, Nothing, "files"),
    c("file.save", "Save", FILE, Some(Shortcut::cmd("S")), Document, "save"),
    c("file.save_as", "Save as…", FILE, Some(Shortcut::cmd_shift("S")), Document, "save"),
    c("file.close", "Close file", FILE, Some(Shortcut::cmd("W")), Document, "close"),
    c("file.close_all", "Close all", FILE, Some(Shortcut::cmd_shift("W")), Document, "close"),
    c("file.revert", "Revert", FILE, None, Undo, "rotate_ccw"),
    c("print.dialog", "Print…", FILE, Some(Shortcut::cmd("P")), Printing, "printer"),
    c("file.properties", "Document properties…", FILE, Some(Shortcut::cmd("D")), Document, "info"),
    c("file.word_count", "Word count…", FILE, None, Copying, "hash"),
    ct("edit.undo", "Undo", EDIT, Some(Shortcut::cmd("Z")), Undo, "undo"),
    ct("edit.redo", "Redo", EDIT, Some(Shortcut::cmd_shift("Z")), Redo, "redo"),
    c("edit.find", "Find…", EDIT, Some(Shortcut::cmd("F")), Document, "search"),
    // Find and replace, in Edit text mode (the Find box's Replace row). Not ⌘H/Ctrl+H: macOS
    // takes ⌘H to hide the app, and Ctrl+H is Read mode on Windows and Linux (as in Acrobat).
    c("edit.replace", "Replace…", EDIT, Some(Shortcut::cmd_shift("H")), Modification, "replace"),
    c("edit.advanced_search", "Advanced search…", EDIT, Some(Shortcut::cmd_shift("F")), Document, "search"),
    c("view.palette", "Find tools and commands…", VIEW, Some(Shortcut::cmd("K")), Nothing, "search"),
    // Page display: View ▸ Page display and the rail's button list the base layouts as radios and
    // continuous scrolling as a checkbox, so `menu = None` keeps them out of the generated menus.
    // The palette still runs them.
    c("view.layout.single", "Single page", None, None, Document, "file-text"),
    c("view.layout.two_up", "Two-page view", None, None, Document, "columns-2"),
    c("view.continuous", "Continuous scrolling", None, None, Document, "swap_vertical"),
    c("view.page_gaps", "Show gaps between pages", None, None, Document, "swap_vertical"),
    c("view.layout.cover", "Show cover page in two-page view", None, None, TwoPageView, "bookmark"),
    // Acrobat's view modes, a page display and a zoom at once (the rail's Page display menu).
    c("view.fit_width_scrolling", "Fit to width scrolling", None, None, Document, "swap_horizontal"),
    c("view.fit_one_page", "Fit one full page", None, None, Document, "maximize_2"),
    // In View ▸ Zoom with the view-local zoom keys, so `menu = None` keeps it out of the generated
    // View menu (where it would show twice). The palette and ⌘3 still run it.
    c("view.fit_visible", "Fit visible", None, Some(Shortcut::cmd("3")), Document, "scan"),
    c("view.marquee_zoom", "Marquee zoom", VIEW, None, Document, "zoom_in"),
    // The view-local zoom, rotation and page-step commands: the catalogue places them in the View menu
    // and adds their further default chords.
    c("view.zoom.in", "Zoom in", None, Some(Shortcut::cmd("+")), Document, "zoom_in"),
    c("view.zoom.out", "Zoom out", None, Some(Shortcut::cmd("−")), Document, "zoom_out"),
    c("view.zoom.page_level", "Zoom to page level", None, Some(Shortcut::cmd("0")), Document, "maximize_2"),
    c("view.zoom.actual_size", "Actual size", None, Some(Shortcut::cmd("1")), Document, "scan"),
    c("view.zoom.fit_width", "Fit to width", None, Some(Shortcut::cmd("2")), Document, "move-horizontal"),
    c("view.rotate.cw", "Rotate view clockwise", None, Some(Shortcut::cmd_shift("+")), Document, "rotate_cw"),
    c("view.rotate.ccw", "Rotate view counterclockwise", None, Some(Shortcut::cmd_shift("−")), Document, "rotate_ccw"),
    c("view.first_page", "First page", None, Some(Shortcut::cmd_shift("Up")), Document, "chevrons_left"),
    c("view.last_page", "Last page", None, Some(Shortcut::cmd_shift("Down")), Document, "chevrons_right"),
    c("view.next_page", "Next page", None, Some(Shortcut::cmd("Right")), Document, "chevron_down"),
    c("view.previous_page", "Previous page", None, Some(Shortcut::cmd("Left")), Document, "chevron_up"),
    // Acrobat's column select: drag a rectangle and select only the text inside it. Alt/Option-
    // drag with the Select tool does the same; this is the way in where the desktop takes
    // Alt-drag for moving windows (several Linux window managers).
    // Copy events stay with the frontend so focused text inputs and page clipboard routing keep ownership.
    c("edit.copy", "Copy", EDIT, None, Copying, "copy"),
    // Comments travel between documents as XFDF (M14): ⌘C with comments selected copies them,
    // ⌘V pastes the copies onto the current page; the strip's Copy/Paste in the menus too.
    c("comment.copy", "Copy comments", EDIT, None, Document, "copy"),
    c("comment.paste", "Paste comments", EDIT, None, Annotate, "clipboard-paste"),
    c("edit.column_select", "Column select", EDIT, None, Document, "text-select"),
    c("edit.snapshot", "Take a snapshot", EDIT, None, Copying, "camera"),
    c("view.full_screen", "Full screen mode", VIEW, Some(Shortcut::cmd("L")), Document, "maximize"),
    // The window fills the screen and keeps its menu bar and panels (#7954): F11, as in browsers
    // and most desktop apps. macOS keeps its own ⌃⌘F and green button, so F11 stays unbound there.
    CommandSpec {
        shortcut_on_mac: false,
        ..c(
            "view.full_screen_with_menu_bar",
            "Full screen mode with menu bar",
            VIEW,
            Some(Shortcut { command: false, shift: false, mac_ctrl: false, key: "F11" }),
            Nothing,
            "monitor",
        )
    },
    c("view.read_mode", "Read mode", VIEW, Some(Shortcut { command: true, shift: false, mac_ctrl: true, key: "H" }), Document, "book-open"),
    // Split view (Acrobat's Window ▸ Split): the current document in two panes, or back to one;
    // a tab's right-click menu also splits right or down with any tab.
    c("view.split", "Split", VIEW, Some(Shortcut::cmd("\\")), Document, "columns-2"),
    // A document can hide the toolbars, menu and panels (ISO 32000-2 Table 147); this brings them
    // back for its tab, and with nothing hidden hides them.
    c(
        "view.toggle_interface",
        "Show or hide toolbars and panels",
        VIEW,
        Some(Shortcut { command: false, shift: false, mac_ctrl: false, key: "F8" }),
        Document,
        "panel-left",
    ),
    // Browsers' tab keys (#1542): Ctrl+Tab on every platform, ⌃Tab rather than ⌘Tab on macOS,
    // where the system takes ⌘Tab. They follow the tabs' order on screen and wrap around, and
    // also run from Combine files, which has no document open.
    c("view.next_tab", "Next tab", VIEW, Some(Shortcut { command: false, shift: false, mac_ctrl: true, key: "Tab" }), Nothing, "chevron_right"),
    c("view.previous_tab", "Previous tab", VIEW, Some(Shortcut { command: false, shift: true, mac_ctrl: true, key: "Tab" }), Nothing, "chevron_left"),
    // View-local history also appears in the Page navigation section; don't duplicate its menu.
    c("view.previous_view", "Previous view", None, Some(Shortcut::cmd("[")), Document, "chevron_left"),
    c("view.next_view", "Next view", None, Some(Shortcut::cmd("]")), Document, "chevron_right"),
    c("view.focus_page_input", "Go to page…", VIEW, Some(Shortcut::cmd_shift("N")), Document, "text-cursor-input"),
    c(
        "view.side_panel",
        "Show or hide the side panel",
        VIEW,
        Some(Shortcut { command: false, shift: false, mac_ctrl: false, key: "F4" }),
        Nothing,
        "panel-right",
    ),
    c(
        "view.tools_pane",
        "Show or hide the Tools panel",
        VIEW,
        Some(Shortcut { command: false, shift: true, mac_ctrl: false, key: "F4" }),
        Nothing,
        "panel-left",
    ),
    c("view.rulers", "Rulers", VIEW, Some(Shortcut::cmd("R")), Document, "ruler"),
    c("ui.dock.reset", "Reset side panels", VIEW, None, Nothing, "settings"),
    c("view.theme", "Switch light / dark theme", None, None, Nothing, "moon"),
    c("view.theme.system", "Use system setting", None, None, Nothing, "settings"),
    c("view.theme.light", "Light gray", None, None, Nothing, "sun"),
    c("view.theme.dark", "Dark gray", None, None, Nothing, "moon"),
    c("view.page_appearance.original", "Original", None, None, Nothing, "sun"),
    c("view.page_appearance.warm_paper", "Warm Paper", None, None, Nothing, "sun"),
    c("view.page_appearance.warm_paper_contrast", "Warm Paper Contrast", None, None, Nothing, "sun"),
    c("view.page_appearance.warm_paper_dark", "Warm Paper Dark", None, None, Nothing, "moon"),
    c("view.page_appearance.e_ink", "E-Ink", None, None, Nothing, "sun"),
    c("view.page_appearance.e_ink_dark", "E-Ink Dark", None, None, Nothing, "moon"),
    c("view.page_appearance.twilight", "Twilight", None, None, Nothing, "moon"),
    c("view.page_appearance.night_contrast", "Night Contrast", None, None, Nothing, "moon"),
    c("view.page_appearance.console", "Console", None, None, Nothing, "moon"),
    c("view.page_appearance.sepia", "Sepia", None, None, Nothing, "sun"),
    c("view.page_appearance.rose_pine", "Rose Pine", None, None, Nothing, "moon"),
    c("view.page_appearance.rose_dawn", "Rose Dawn", None, None, Nothing, "sun"),
    c("view.page_appearance.amber_crt", "Amber CRT", None, None, Nothing, "moon"),
    c("view.page_appearance.solarized_dark", "Solarized Dark", None, None, Nothing, "moon"),
    c("view.page_appearance.gruvbox", "Gruvbox", None, None, Nothing, "moon"),
    c("view.page_appearance.nord", "Nord", None, None, Nothing, "moon"),
    c("view.page_appearance.sage_paper", "Sage Paper", None, None, Nothing, "sun"),
    c("view.page_appearance.blueprint", "Blueprint", None, None, Nothing, "moon"),
    // Command+M belongs to Minimize on macOS; Ctrl+M opens Comments elsewhere (#3741).
    CommandSpec { shortcut_on_mac: false, ..c("comment.list", "Comments panel", VIEW, Some(Shortcut::cmd("M")), Document, "message-square-text") },
    c("comment.note", "Add a sticky note", None, None, Annotate, "sticky-note"),
    c("comment.freetext", "Add a text box", None, None, Annotate, "type"),
    c("comment.highlight", "Highlight text", None, None, Annotate, "highlighter"),
    c("comment.underline", "Underline text", None, None, Annotate, "text_underline"),
    c("comment.strikeout", "Strikethrough text", None, None, Annotate, "text_strikethrough"),
    c("comment.squiggly", "Squiggly underline text", None, None, Annotate, "spline"),
    c("comment.freehand_highlight", "Freehand-Highlight", None, None, Annotate, "freehand-highlighter"),
    c("comment.ink", "Draw freehand", None, None, Annotate, "pencil"),
    c("comment.line", "Draw a line", None, None, Annotate, "minus"),
    c("comment.arrow", "Draw an arrow", None, None, Annotate, "move-right"),
    c("comment.square", "Draw a rectangle", None, None, Annotate, "square"),
    c("comment.circle", "Draw an oval", None, None, Annotate, "circle"),
    c("comment.polygon", "Draw a polygon", None, None, Annotate, "pentagon"),
    c("comment.polyline", "Draw connected lines", None, None, Annotate, "spline"),
    c("comment.cloud", "Draw a cloud", None, None, Annotate, "cloud"),
    c("comment.callout", "Add a callout", None, None, Annotate, "message-square-quote"),
    c("comment.caret", "Insert text", None, None, Annotate, "message-square-text"),
    c("comment.replace", "Replace text", None, None, Annotate, "replace"),
    c("comment.attach", "Attach a file", None, None, Annotate, "paperclip"),
    c("comment.eraser", "Erase drawings", None, None, Annotate, "eraser"),
    c("form.fields", "Form fields panel", VIEW, None, Document, "list"),
    c("form.clear", "Clear form", EDIT, None, FillForms, "eraser"),
    c("comment.flatten", "Flatten comments", None, None, HasComments, "layers"),
    c("comment.import", "Import comments…", None, None, Import, "file-input"),
    c("comment.stamp", "Add a stamp", None, None, Annotate, "stamp"),
    c("comment.export", "Export all comments to data file…", None, None, HasCommentsCopying, "file-output"),
    c("comment.hide_all", "Hide all comments", None, None, Document, "eye_off"),
    c("comment.summarize", "Summarize comments", None, None, HasComments, "file-text"),
    c("form.import_data", "Import form data…", None, None, ImportFields, "file-input"),
    c("form.export_data", "Export form data…", None, None, HasFieldsCopying, "file-output"),
    c("standards.pdfa", "PDF/A…", None, None, Document, "file-check"),
    c("actions.wizard", "Action Wizard…", None, None, Nothing, "list-checks"),
    c("actions.distribution", "Prepare for distribution…", None, None, Nothing, "send"),
    c("actions.optimize_scans", "Optimize scanned documents…", None, None, Nothing, "scan-text"),
    c("doc.compare", "Compare files…", None, None, Document, "git-compare"),
    c("form.detect", "Detect form fields", None, None, Modification, "scan"),
    c("form.merge_data", "Merge data files into spreadsheet…", None, None, Nothing, "file-spreadsheet"),
    c("form.flatten", "Flatten form fields", None, None, HasFields, "layers"),
    c("form.prepare", "Prepare a form", None, None, Modification, "text-cursor-input"),
    c("form.tab_order.row", "Tab order: by rows", None, None, HasFields, "rows-3"),
    c("form.tab_order.column", "Tab order: by columns", None, None, HasFields, "columns-3"),
    c("form.tab_order.structure", "Tab order: by document structure", None, None, HasFields, "list"),
    c("form.calculation_order", "Calculation order", None, None, Document, "list_numbered"),
    c("edit.text", "Add text", None, None, Modification, "type"),
    c("edit.edit_text", "Edit text & images", None, None, Modification, "text-cursor-input"),
    c("edit.link", "Add or edit links", None, None, Modification, "link"),
    c("edit.attach", "Attach a file…", EDIT, None, Modification, "paperclip"),
    c("edit.links_from_urls", "Create links from URLs", None, None, Modification, "link"),
    c("edit.remove_links", "Remove all links", None, None, Modification, "trash-2"),
    c("edit.bates", "Add Bates numbering…", None, None, Modification, "hash"),
    c("edit.bates_files", "Add Bates numbering to files…", None, None, Nothing, "files"),
    c("edit.image", "Add image…", None, None, Modification, "image-plus"),
    c("redact.mark", "Redact text and images", None, None, Modification, "rectangle"),
    c("redact.pages", "Redact pages…", None, None, Modification, "file-x"),
    c("redact.search", "Find text and redact…", None, None, Modification, "file-search"),
    c("redact.properties", "Redaction properties…", None, None, Document, "settings-2"),
    c("redact.apply", "Apply redactions…", None, None, HasRedactions, "check"),
    c("redact.clear", "Clear redaction marks", None, None, HasRedactions, "eraser"),
    c("protect.remove_hidden", "Remove hidden information…", None, None, Modification, "eye_off"),
    c("redact.sanitize", "Sanitize document…", None, None, Modification, "sparkles"),
    c("form.field.properties", "Field properties…", None, None, HasFields, "settings-2"),
    c("form.add.text", "Add a text field", None, None, Modification, "text-cursor-input"),
    c("form.add.text_table", "Add text field table", None, None, Modification, "grid"),
    c("form.add.checkbox", "Add a checkbox", None, None, Modification, "check-circle-2"),
    c("form.add.radio", "Add a radio button", None, None, Modification, "circle"),
    c("form.add.combo", "Add a drop-down list", None, None, Modification, "chevron_down"),
    c("form.add.list", "Add a list box", None, None, Modification, "list"),
    c("form.add.button", "Add a button", None, None, Modification, "square"),
    c("form.add.image", "Add an image field", None, None, Modification, "image"),
    c("form.add.date", "Add a date field", None, None, Modification, "clock-3"),
    c("form.add.signature", "Add a digital signature field", None, None, Modification, "signature"),
    c("sign.digital", "Digitally sign", None, None, Document, "signature"),
    c("sign.certify", "Certify (visible signature)", None, None, Document, "badge-check"),
    c("sign.certify_invisible", "Certify (invisible signature)", None, None, Document, "badge-check"),
    c("sign.validate", "Validate all signatures", None, None, Document, "badge-check"),
    c("sign.panel", "Signatures panel", VIEW, None, Document, "signature"),
    c("sign.fill.text", "Fill & Sign: add text", None, None, Annotate, "type"),
    c("sign.fill.check", "Fill & Sign: checkmark", None, None, Annotate, "check"),
    c("sign.fill.cross", "Fill & Sign: cross", None, None, Annotate, "close"),
    c("sign.fill.dot", "Fill & Sign: dot", None, None, Annotate, "target"),
    c("sign.fill.line", "Fill & Sign: line", None, None, Annotate, "minus"),
    c("sign.fill.date", "Fill & Sign: date", None, None, Annotate, "clock-3"),
    c("sign.fill.signature", "Fill & Sign: sign", None, None, Annotate, "signature"),
    c("sign.fill.initials", "Fill & Sign: initials", None, None, Annotate, "signature"),
    c("sign.fill.signature.change", "Fill & Sign: change signature", None, None, Nothing, "signature"),
    c("sign.fill.signature.remove", "Fill & Sign: remove saved signature", None, None, Nothing, "close"),
    c("sign.fill.initials.remove", "Fill & Sign: remove saved initials", None, None, Nothing, "close"),
    c("sign.fill.initials.change", "Fill & Sign: change initials", None, None, Nothing, "signature"),
    c("export.image", "Export to image…", FILE, None, Copying, "image"),
    c("optimize.reduce", "Reduce file size…", FILE, None, Document, "file-down"),
    c("optimize.advanced", "Optimize PDF…", FILE, None, Document, "settings-2"),
    c("optimize.audit", "Audit space usage…", None, None, Document, "gauge"),
    c("export.text", "Export to text…", FILE, None, Copying, "type"),
    c("export.docx", "Export to Word…", FILE, None, Copying, "file-text"),
    c("export.pptx", "Export to PowerPoint…", FILE, None, Copying, "presentation"),
    c("export.html", "Export to HTML…", FILE, None, Copying, "file-symlink"),
    c("export.rtf", "Export to RTF…", FILE, None, Copying, "file-text"),
    c("app.preferences", "Preferences…", EDIT, Some(Shortcut::cmd(",")), Nothing, "settings"),
    c("tools.js_console", "JavaScript console…", None, Some(Shortcut::cmd("J")), Document, "square-terminal"),
    c("tools.document_js", "Document JavaScripts…", None, None, Modification, "file-code"),
    c("ocr.recognize", "Recognize text…", None, None, Modification, "scan-text"),
    c("ocr.enhance_camera", "Enhance camera image", None, None, Modification, "camera"),
    c("ocr.enhance", "Enhance scanned file…", None, None, Modification, "sparkles"),
    c("ocr.recognize_batch", "Recognize text in multiple files…", None, None, Nothing, "files"),
    c("ocr.correct", "Correct recognized text…", None, None, Document, "text-select"),
    c("a11y.check", "Check for accessibility…", None, None, Document, "accessibility"),
    c("a11y.find_untagged", "Find untagged content", None, None, Document, "search"),
    c("a11y.autotag", "Automatically tag PDF", None, None, Document, "tag"),
    c("a11y.report", "Open accessibility report", None, None, Document, "file-text"),
    c("a11y.reading_options", "Change reading options…", None, None, Document, "book-open"),
    c("a11y.alt_text", "Add alternate text…", None, None, Modification, "image"),
    c("a11y.autotag_fields", "Tag form fields", None, None, Modification, "tag"),
    c("a11y.tags", "Tags panel", None, None, Document, "tag"),
    c("export.all_images", "Export all images…", FILE, None, Copying, "image"),
    c("edit.header_footer", "Add header & footer…", None, None, Modification, "heading"),
    c("edit.header_footer.update", "Update header & footer…", None, None, Marks(crate::MarkKind::HeaderFooter), "heading"),
    c("edit.header_footer.remove", "Remove header & footer", None, None, Marks(crate::MarkKind::HeaderFooter), "heading"),
    c("edit.watermark", "Add watermark…", None, None, Modification, "stamp"),
    c("edit.watermark.update", "Update watermark…", None, None, Marks(crate::MarkKind::Watermark), "stamp"),
    c("edit.watermark.remove", "Remove watermark", None, None, Marks(crate::MarkKind::Watermark), "stamp"),
    c("edit.background", "Add background…", None, None, Modification, "palette"),
    c("edit.background.update", "Update background…", None, None, Marks(crate::MarkKind::Background), "palette"),
    c("edit.background.remove", "Remove background", None, None, Marks(crate::MarkKind::Background), "palette"),
    c("protect.password", "Protect using password…", FILE, None, Security, "lock"),
    c("protect.remove", "Remove security", FILE, None, ProtectedSecurity, "lock_open"),
    c("protect.unlock", "Enter permissions password…", None, None, Unlock, "lock_open"),
    c("protect.properties", "Security properties…", FILE, None, Document, "shield-check"),
    c("page.organize", "Organize pages", PAGES, None, Document, "layout_grid"),
    c("bookmark.add", "New bookmark", PAGES, Some(Shortcut::cmd("B")), Assembly, "bookmark-plus"),
    c("bookmark.from_structure", "New bookmarks from structure", PAGES, None, Assembly, "list"),
    // Bookmarks from the lines set in chosen text styles, for headings that aren't tagged (#1693).
    c("bookmark.from_text_styles", "New bookmarks from text styles…", PAGES, None, Assembly, "list"),
    c("page.rotate", "Rotate pages clockwise", PAGES, None, Assembly, "rotate_cw"),
    c("page.rotate_ccw", "Rotate pages counterclockwise", PAGES, None, Assembly, "rotate_ccw"),
    c("page.delete", "Delete pages", PAGES, None, Assembly, "trash-2"),
    c("page.insert_blank", "Insert blank page", PAGES, None, Assembly, "new_file"),
    c("page.rotate_dialog", "Rotate pages…", PAGES, None, Assembly, "rotate_cw"),
    c("page.duplicate_before", "Duplicate & insert before", PAGES, None, Assembly, "copy-plus"),
    c("page.duplicate", "Duplicate & insert after", PAGES, None, Assembly, "copy-plus"),
    c("page.reverse", "Reverse pages", PAGES, None, Assembly, "swap_vertical"),
    c("page.crop", "Crop pages", PAGES, None, Assembly, "crop"),
    c("page.boxes", "Set page boxes…", PAGES, None, Assembly, "square-dashed-mouse-pointer"),
    c("page.scale", "Scale pages…", PAGES, None, ModifyAndAnnotate, "maximize"),
    c("page.insert", "Insert pages from file…", PAGES, None, Assembly, "file-input"),
    c("page.replace", "Replace pages…", PAGES, None, Assembly, "replace"),
    c("page.extract", "Extract pages…", PAGES, None, PageExtraction, "file-output"),
    c("page.split", "Split document…", PAGES, None, PageExtraction, "scissors"),
    c("page.number", "Number pages…", PAGES, None, Assembly, "hash"),
    c("prepress.marks", "Add printer marks…", None, None, Modification, "ruler"),
    c("prepress.marks.remove", "Remove printer marks", None, None, Marks(crate::MarkKind::PrinterMarks), "ruler"),
    c("prepress.convert_colors", "Convert colours…", None, None, Modification, "palette"),
    c("prepress.hairlines", "Fix hairlines…", None, None, Modification, "minus"),
    c("page.properties", "Page properties…", PAGES, None, Modification, "info"),
    c("help.shortcuts", "Keyboard shortcuts", HELP, None, Nothing, "circle-help"),
    c("help.discord", "Join the ArtCraft Discord", HELP, None, Nothing, "messages-square"),
    c("help.app_page", "PdfCraft web page", HELP, None, Nothing, "globe"),
    c("help.github", "PdfCraft on GitHub", HELP, None, Nothing, "code-xml"),
    c("help.website", "ArtCraft website", HELP, None, Nothing, "open"),
    c("help.check_updates", "Check for updates…", HELP, None, Nothing, "cloud"),
    c("help.about", "About PdfCraft", HELP, None, Nothing, "info"),
];

pub fn command(id: &str) -> Option<&'static CommandSpec> {
    COMMANDS.iter().find(|c| c.id == id)
}

/// Commands that appear in `menu`, in order.
pub fn menu(menu: &str) -> impl Iterator<Item = &'static CommandSpec> + '_ {
    COMMANDS.iter().filter(move |c| c.menu == Some(menu))
}

/// Whether `spec` can run now, for the document `active` (the focused tab).
pub fn is_enabled(spec: &CommandSpec, session: &Session, active: Option<DocId>) -> bool {
    let doc = active.and_then(|id| session.get(id));
    match spec.needs {
        Nothing => true,
        Document | TwoPageView => doc.is_some(),
        Assembly => doc.is_some_and(|d| d.allows_assembly()),
        PageExtraction => doc.is_some_and(|d| d.allows_page_extraction()),
        Modification => doc.is_some_and(|d| d.allows_modification()),
        Annotate => doc.is_some_and(|d| d.allows_annotation()),
        ModifyAndAnnotate => doc.is_some_and(|d| d.allows_modification() && d.allows_annotation()),
        Copying => doc.is_some_and(|d| d.allows_copying()),
        Printing => doc.is_some_and(|d| d.allows_printing()),
        FillForms => doc.is_some_and(|d| d.allows_form_filling() && !d.form.is_empty()),
        Marks(k) => doc.is_some_and(|d| d.allows_modification() && d.marks().contains(&k)),
        HasComments => doc.is_some_and(|d| d.allows_modification() && !d.info.annotations.is_empty()),
        HasFields => doc.is_some_and(|d| d.allows_modification() && !d.form.is_empty()),
        Import => doc.is_some_and(|d| {
            d.allows_modification() || d.allows_annotation() || (d.allows_form_filling() && (!d.form.is_empty() || d.xfa.is_some()))
        }),
        ImportFields => doc.is_some_and(|d| (d.allows_modification() || d.allows_form_filling()) && !d.form.is_empty()),
        // Exporting comments or form data copies the document's content out of it (Table 22,
        // bit 5), which is what `export_data` checks, so the entry must not offer it otherwise.
        HasCommentsCopying => doc.is_some_and(|d| d.allows_modification() && d.allows_copying() && !d.info.annotations.is_empty()),
        HasFieldsCopying => doc.is_some_and(|d| d.allows_modification() && d.allows_copying() && !d.form.is_empty()),
        HasRedactions => doc.is_some_and(|d| d.allows_modification() && d.redaction_marks() > 0),
        Security => doc.is_some_and(|d| d.allows_security_change() || d.can_unlock()),
        ProtectedSecurity => doc.is_some_and(|d| (d.allows_security_change() || d.can_unlock()) && d.security_summary().is_some()),
        Unlock => doc.is_some_and(|d| d.can_unlock()),
        Undo => doc.is_some_and(|d| d.can_undo().is_some()),
        Redo => doc.is_some_and(|d| d.can_redo().is_some()),
    }
}

/// The edit `spec` names now, with the wording that names it ("Undo {}"), so an interface can say
/// each part in its own language. `None` for every other command, and when there is nothing to undo.
pub fn current_edit<'a>(spec: &CommandSpec, session: &'a Session, active: Option<DocId>) -> Option<(&'static str, &'a crate::Label)> {
    let doc = active.and_then(|id| session.get(id))?;
    match spec.id {
        "edit.undo" => doc.undo_label().map(|l| ("Undo {}", l)),
        "edit.redo" => doc.redo_label().map(|l| ("Redo {}", l)),
        _ => None,
    }
}

/// The label to show for `spec` now ("Undo Rotate page" rather than "Undo").
pub fn current_label(spec: &CommandSpec, session: &Session, active: Option<DocId>) -> String {
    match current_edit(spec, session, active) {
        Some((wording, label)) => wording.replacen("{}", label.as_str(), 1),
        None => spec.label.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_shortcuts_are_unique() {
        let mut ids = std::collections::HashSet::new();
        for c in COMMANDS {
            assert!(ids.insert(c.id), "duplicate id {}", c.id);
        }
        for mac in [false, true] {
            let mut keys = std::collections::HashSet::new();
            for c in COMMANDS {
                if let Some(s) = c.shortcut_for(mac) {
                    assert!(keys.insert(s.label(mac)), "duplicate shortcut {} ({})", s.label(mac), c.id);
                }
            }
        }
    }

    #[test]
    fn every_ready_catalogue_item_is_a_registered_command() {
        for g in crate::catalog::TOOL_GROUPS {
            for s in g.sections {
                for i in s.items {
                    if i.availability == crate::catalog::Availability::Ready {
                        assert!(command(i.command).is_some(), "catalogue item {} ({}) is Ready but not registered", i.label, i.command);
                    }
                }
            }
        }
    }

    #[test]
    fn shortcut_labels_follow_platform_conventions() {
        let s = command("file.save_as").unwrap().shortcut.unwrap();
        assert_eq!(s.label(true), "⇧⌘S");
        assert_eq!(s.label(false), "Ctrl+Shift+S");
        assert_eq!(command("view.read_mode").unwrap().shortcut.unwrap().label(true), "⌃⌘H");
        assert_eq!(command("comment.list").unwrap().shortcut_for(false).unwrap().label(false), "Ctrl+M");
        assert_eq!(Shortcut::cmd("+").label(false), "Ctrl++");
        assert_eq!(Shortcut::cmd_shift("−").label(true), "⇧⌘−");
        assert_eq!(Shortcut::cmd_shift("−").label(false), "Ctrl+Shift+−");
        assert_eq!(Shortcut::command_name(true), "⌘");
        assert_eq!(Shortcut::command_name(false), "Ctrl");
    }

    #[test]
    fn comments_shortcut_preserves_macos_minimize() {
        let comments = command("comment.list").unwrap();
        assert_eq!(comments.shortcut_for(false), Some(Shortcut::cmd("M")));
        assert_eq!(comments.shortcut_for(true), None, "macOS Command+M is reserved for Minimize");
        assert_eq!(command("file.save_as").unwrap().shortcut_for(true), Some(Shortcut::cmd_shift("S")));
    }

    #[test]
    fn enablement_follows_the_document_state() {
        let mut s = Session::new();
        let undo = command("edit.undo").unwrap();
        let save = command("file.save").unwrap();
        assert!(!is_enabled(save, &s, None));
        assert!(is_enabled(command("file.open").unwrap(), &s, None));
        let id = s.open("a.pdf", None, std::sync::Arc::new(crate::tests::fixture(2)), None).unwrap();
        assert!(is_enabled(save, &s, Some(id)));
        assert!(!is_enabled(undo, &s, Some(id)));
        s.apply(id, crate::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
        assert!(is_enabled(undo, &s, Some(id)));
        assert_eq!(current_label(undo, &s, Some(id)), "Undo Rotate page");
    }
}
