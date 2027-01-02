//! pdfcraft-ui-egui — the first PdfCraft shell (L7).
//!
//! Layout grammar follows plan/acrobat/02-ui-ux.md §1: tab strip, mode bar, left tool panel,
//! floating quick-action bar, document area, right panel + right rail with page navigation.
//! Everything here is presentation: documents, rendering and the tool catalogue live in
//! `pdfcraft-engine`.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
// The settings object in `persist` is one `json!` literal past the default limit of 128.
#![recursion_limit = "256"]

/// PdfCraft as craft-update knows it, with its 128 px icon and accent colour: the update
/// prompt shows both, and an AppImage's menu entry gets the icon.
#[cfg(not(target_arch = "wasm32"))]
pub const UPDATE_APP: craft::update::app::App = craft::update::app::App {
    icon_png: Some(include_bytes!("../../../assets/app-icon/hicolor/128x128/apps/ai.storyteller.pdfcraft.png")),
    accent: Some([0xb7, 0x02, 0x28]),
    ..craft::update::suite::PDFCRAFT
};

/// PdfCraft as the framework's services know it (the host, About, recovery).
pub const APP_INFO: craft::host::AppInfo = craft::host::AppInfo { id: "pdfcraft", name: "PdfCraft", version: env!("CARGO_PKG_VERSION") };

/// Translate an English UI string into the current language (see [`i18n`]).
macro_rules! tl {
    ($s:expr) => {
        $crate::i18n::t($s)
    };
}

/// [`tl!`] for a label whose meaning depends on where it appears ("Type" is a column and a
/// button): a catalog can translate it under `context`, otherwise the plain translation is used.
macro_rules! tl_ctx {
    ($context:expr, $s:expr) => {
        $crate::i18n::tr_ctx($crate::i18n::current(), $context, $s)
    };
}
pub mod canvas;
mod chrome;
pub use combine_ui::{CombineView, Lock as CombineLock, SortKey};
mod commands;
pub mod control;
mod menus;
mod properties_session;
/// Header & footer / watermark / background dialog types (tests and automation).
pub mod marks {
    pub use crate::marks_ui::MarksDraft;
    pub use craft::pages::{PageRange, PageScope, Subset};
}
pub use content_ui::TextDraft;
pub use create_ui::Clip;
pub use sign_ui::{DigitalIdEntry, SignDraft, SignGraphic, SignStep};
mod dialogs;
mod shown_boxes;
pub use edit_text_ui::{CropMode, ImageSelection};
mod editing;
mod home;
mod hotbar;
mod panels;
pub mod panes;
pub mod tab_group;
pub use print_ui::{
    DefaultPaperSource, DriverDialog, Handling as PrintHandling, OptionsSource, PrintDraft, PrinterPapersSource, PrinterSetup, PrinterSource,
    Spooler, TwoSidedSource, Which as PrintWhich, system_printers, system_two_sided,
};
pub use redact_ui::{HiddenDraft, RedactPrefs, SearchDraft as RedactSearchDraft, SearchMode as RedactSearchMode};
pub use tab_group::{TabGroup, TabGroupColor, TabGroupId};
pub mod i18n;
pub mod viewer_prefs;
// PLAN: the lead adds `mod notices; mod icons; mod brand; mod colour_picker; pub mod fonts;` here, and `pub mod settings;` in app.rs, at combine (L-212).

use pdfcraft_engine::{DocId, Session};

pub use app::AppServices;
#[cfg(not(target_arch = "wasm32"))]
pub use app::UpdateSource;
pub use canvas::DocView;

/// Smallest window the shell is laid out for, in egui points (logical pixels, so the OS scale
/// factor is already applied: 480 points are 600 px at 125 % and 720 px at 150 %). 480 is half of a
/// 1440-wide screen at 150 % scaling, the tightest common half-screen split on Windows; the mode
/// bar, tab strip and notice bars adapt below the old 820 minimum (#1913).
pub const MIN_WINDOW_SIZE: [f32; 2] = [480.0, 520.0];
pub use dialogs::properties::PropsTab;
pub use editing::SaveTarget;
pub use files::{ExtractOptions, FilePurpose, SplitPlan};
pub use recovery::AUTOSAVE_SECS;
pub use workflows::js_dialogs::JsDialog;
pub use workflows::js_ui::ScriptFailure;
pub use workflows::ocr_verify::{OcrVerify, Phase};

pub mod agent_scope;
#[cfg(not(target_arch = "wasm32"))]
mod agent_settings;
#[cfg(not(target_arch = "wasm32"))]
pub mod agents;
mod app;
pub(crate) mod brand;
pub(crate) mod colour_picker;
pub mod confined_files;
pub(crate) mod credits_data;
pub mod fonts;
mod frame_guard;
mod hooks;
pub(crate) mod icons;
pub(crate) mod notices;
mod persist;
mod platform;
#[cfg(not(target_arch = "wasm32"))]
mod script_dialog;
mod state;
pub mod tab_windows;
mod tools;
mod workflows;

pub(crate) use app::same_file;
pub use app::settings;
pub(crate) use app::{MAX_AUTHOR_CHARS, copy_refused, date_text_for_pdf, print_refused};
use canvas::image_pick;
pub use canvas::scroll_speed;
use canvas::signature_drag;
use canvas::zoom_snap;
pub use dialogs::bookmark_styles_ui;
use dialogs::comment_props;
use dialogs::convert_colours_ui;
use dialogs::hairlines_ui;
use dialogs::marks_ui;
use dialogs::pageboxes;
use dialogs::printer_marks_ui;
use dialogs::rename_ui;
use dialogs::standards_ui;
use dialogs::word_count_ui;
pub use home::folders_ui;
pub use hooks::{HostDirtyFn, HostSaveFn};
use menus::tab_context;
use panels::all_tools_ui;
use panels::comments_panel;
use panels::format_text_ui;
use panels::organize_panel;
use panels::properties_panel;
pub use panels::side_panels;
pub use persist::last_session;
pub use persist::last_view;
pub use persist::paper;
use persist::recovery;
pub use persist::units;
#[cfg(target_os = "macos")]
use platform::macos_association;
#[cfg(not(target_arch = "wasm32"))]
use platform::open_worker;
pub use platform::ui_scale;
#[cfg(not(target_arch = "wasm32"))]
use state::OpenRequest;
pub use state::{
    CommentClip, DeletePagesDraft, LeftPanel, LinkOrigin, Mode, OpenOutcome, PageClip, PagePropsDraft, PasswordPrompt, PendingLink,
    PendingRemoteLink, QuickTool, RECENT_FILES_DEFAULT, RECENT_FILES_MAX, RecentFile, RightPanel, UnlockPrompt,
};
pub use tools::bulk_fields;
use tools::calc_order_ui;
use tools::camera_ui;
pub use tools::comments;
use tools::content_ui;
use tools::edit_text_ui;
pub use tools::field_table_ui;
pub use tools::fill_sign;
pub use tools::forms_ui;
use tools::link_ui;
use tools::measure_ui;
use tools::object_ui;
pub use tools::prepare;
use tools::redact_ui;
use tools::sign_ui;
use tools::stamps_ui;
use tools::tags_ui;
use workflows::a11y_ui;
use workflows::actions_ui;
use workflows::combine_grid;
use workflows::combine_ui;
use workflows::compare_ui;
use workflows::create_ui;
use workflows::export_ui;
use workflows::files;
pub(crate) use workflows::job_count::JobCount;
use workflows::js_dialogs;
use workflows::js_ui;
#[cfg(target_arch = "wasm32")]
use workflows::ocr_route;
use workflows::ocr_ui;
use workflows::ocr_verify;
#[cfg(target_arch = "wasm32")]
use workflows::ocr_web;
use workflows::optimize_ui;
use workflows::print_paper;
use workflows::print_ui;
use workflows::scan_clean_ui;
use workflows::web_print;

/// A background job queue of the app, built over the host's jobs and the app's wake.
type Queue<K, R> = craft::host::queue::JobQueue<K, R>;

/// A file being opened in the background, waiting for the open queue's answer.
#[cfg(not(target_arch = "wasm32"))]
struct PendingOpen {
    token: u64,
    name: String,
    from_attachment: Option<state::PendingAttachment>,
    path: Option<String>,
    stamp: Option<craft::platform::watch::FileStamp>,
    activate: bool,
    after_open: Option<pdfcraft_render::RemoteDestination>,
    recovered: Option<craft::platform::autosave::RecoveryEntry>,
    then: Vec<state::OpenCommand>,
    display_override: Option<state::LaunchView>,
    /// An answer taken from the queue and kept back for later (a password prompt waiting for an
    /// earlier file's password retry).
    ready: Option<open_worker::ResultKind>,
    /// Reopen Closed Tab asked for it: its closed-tab entry goes once it has opened, and stays when it fails.
    reopen: bool,
    /// Optional tab group and originating pane to join once the opened tab is created ("New tab in group").
    target_group: Option<last_session::OpenGroup>,
}

/// A named destination being looked up in a document.
#[cfg(not(target_arch = "wasm32"))]
struct PendingDestination {
    doc: DocId,
    name: String,
    /// A launch with a zoom asked for it: the place is shown at the view's zoom, not the destination's own.
    keep_zoom: bool,
}

#[cfg(not(target_arch = "wasm32"))]
struct OpeningNotice {
    token: u64,
    lang: i18n::Lang,
    label: String,
}

pub struct PdfCraftApp {
    /// The app's services: jobs, files, settings sections, commands. Every queue is built from it.
    pub(crate) host: std::sync::Arc<craft::host::Host>,
    host_date_language: Option<String>,
    ui_font_language: Option<&'static str>,
    /// Asks for a frame from any thread; every queue calls it when a job finishes.
    pub(crate) wake: craft::host::Wake,
    /// Files the operating system, another launch, a drop or the embedding page asked to open.
    intake: craft::platform::open::FileIntake,
    /// The native file panels the host's file service asks through; pumped every pass.
    #[cfg(not(target_arch = "wasm32"))]
    file_panels: Option<craft::dialogs::service::FilePanels>,
    /// The settings store the preferences are read from and written to.
    pub(crate) settings: Option<settings::Store>,
    /// The dialogs, prompts and notices the app has open, and their results.
    pub dialogs: craft::ui::dialog::DialogHost,
    /// The questions an open asks (password, unlock, links, full screen) on the dialog host.
    pub(crate) prompts: dialogs::prompts::OpenPrompts,
    /// Preferences, while its window is open.
    pub(crate) preferences: Option<dialogs::preferences::PreferencesSession>,
    /// Keyboard Shortcuts, while its window is open.
    pub(crate) shortcuts: Option<dialogs::shortcuts::ShortcutsSession>,
    /// Split view (`panes`); which pane shows each tab is its view's.
    pub panes: panes::Panes,
    /// Where the side panels are docked, their sizes and which are open. One `Arc` across frames: the dock area keys
    /// what it derives on the workspace's revision, so edits go through `Arc::make_mut`.
    pub dock: std::sync::Arc<craft::behavior::dock::Workspace<side_panels::PanelId>>,
    /// The app-scope command states the runtime reads, written each frame only when a command's state changed.
    pub(crate) command_states: craft::ui::contract::Tracked<craft::ui::runtime::commands::CommandStates>,
    /// What the dock reads of the panels' specs, refreshed before each dock pass.
    pub(crate) dock_specs: craft::ui::contract::Tracked<side_panels::DockSpecs>,
    /// The dock panels shown this pass (the rest hidden), moved only when the set changes.
    pub(crate) dock_shown: craft::ui::contract::Tracked<std::collections::BTreeSet<craft::ui::docking::PanelKey>>,
    /// The side the rail of panel buttons sits on.
    pub rail_side: craft::behavior::DockSide,
    /// Whether the rail's view controls sit in a bar above the document instead of in the rail (#5240).
    pub rail_controls_top: bool,
    pub session: Session,
    /// The interface language signature status captions were last drawn in.
    pub(crate) status_captions_lang: Option<i18n::Lang>,
    pub views: Vec<DocView>,
    /// The last pass that drew the Pages panel, for any document: switching or closing tabs doesn't open it again.
    pub(crate) pages_panel_pass: u64,
    pub(crate) closed_tabs: Vec<String>,
    /// Browser-styled tab groups for document tabs.
    pub tab_groups: Vec<tab_group::TabGroup>,
    pub next_group_id: u64,
    pub editing_group: Option<tab_group::TabGroupId>,
    pub group_title_draft: String,
    /// The Rename dialog's name being typed.
    pub(crate) rename_draft: Option<rename_ui::RenameDraft>,
    /// A name typed in Rename whose "Save and Rename" save did not go through; the dialog opens
    /// again with it on the next frame.
    pub(crate) rename_returned: rename_ui::Returned,
    /// `None` shows the Home tab.
    pub active: Option<usize>,
    /// The active document during the previous frame, so a deferred keyboard Save from that frame
    /// never saves a different document that became active before the next frame's `before_input`.
    pub(crate) last_frame_active: Option<DocId>,
    /// A field refused the typing committed this frame: the shortcuts pressed in the same frame
    /// (⌘S right after Enter), which fire at the start of the next, don't run behind the refusal.
    pub(crate) typing_refused: bool,
    pub mode: Mode,
    /// Workspace used for newly opened PDFs; independent of PDF Initial View metadata.
    pub default_mode: Mode,
    /// Page display and zoom for newly opened PDFs that don't ask for their own (Preferences ▸
    /// Documents and view). Continuous scrolling at fit width by default, which never snaps
    /// between pages.
    pub view_defaults: canvas::ViewDefaults,
    /// Whether to show ordinary AcroForm reminders across documents and restarts.
    pub show_form_field_reminder: bool,
    /// Preferences ▸ Highlight fields for newly opened forms (saved as `highlight_fields`).
    pub(crate) highlight_fields: bool,
    /// The unit page sizes and margins are shown in (Preferences ▸ Documents and view).
    pub units: units::Unit,
    /// Whether page-defined art, trim and bleed boxes are shown.
    pub show_page_boxes: bool,
    /// The paper Create ▸ Blank page makes (#5644): the system region's.
    pub blank_paper: paper::Paper,
    /// Explicit CLI/control mode lasts for this session and is never persisted.
    mode_override: Option<Mode>,
    pub left: LeftPanel,
    /// The side panel F4 reopens: the one open last.
    pub(crate) last_right: RightPanel,
    /// The height of the notice bars over the document, as the last pass drew them: the dock keeps the floating
    /// toolbar below them.
    pub(crate) notice_inset: f32,
    /// Whether the Tools pane was in the dock when the floating toolbar was last placed: the toolbar follows the page area's
    /// left edge as the pane closes and opens.
    pub(crate) toolbar_tools_open: bool,
    /// Whether the Tools pane was at the start edge the last time it was open: closing it moves the page area's left edge,
    /// and so the toolbar, only then.
    pub(crate) toolbar_tools_at_start: bool,
    /// The page area's left edge and the floating toolbar's left edge as the last pass that showed the toolbar placed
    /// them: the toolbar follows that edge as the rail and its panel move it. `None` until the toolbar has shown floating.
    pub(crate) toolbar_margin: Option<(f32, f32)>,
    /// The layout is the one the app started with or the settings restored, and no pass has measured the page edge a
    /// document's panels set since: that pass puts a floating toolbar the layout left over those panels beside the edge
    /// (`settle_a_restored_toolbar`).
    pub(crate) toolbar_restored: bool,
    /// The dock was reset and the floating toolbar still waits for its place beside the page area, which the dock knows
    /// only once it has placed its columns with the toolbar shown.
    pub(crate) place_toolbar: bool,
    /// The last automatic Tools width, for preserving a user-resized dock.
    pub(crate) default_tools_width: f32,
    /// The right panel that was open when the user switched to Read mode, which starts with the
    /// panes closed; leaving Read mode brings it back unless the user opened or closed a pane in
    /// Read mode meanwhile.
    right_before_read: Option<RightPanel>,
    /// The user closed the Comments panel, so picking a comment tool leaves it closed until they
    /// open it again (#225). Remembered across restarts.
    pub comments_panel_closed: bool,
    /// The user closed the right panel, so opening a document leaves it closed instead of
    /// showing its comments or bookmarks (#1590). Remembered across restarts.
    pub right_panel_closed: bool,
    /// A portfolio that just opened and the name-tree key of the attachment it presents first
    /// (`/Collection /D`), opened by [`Self::present_portfolios`] on the next frame while the
    /// portfolio is still the active tab.
    portfolio_initial: Option<(DocId, String)>,
    /// The document whose tab [`Self::present_portfolios`] last saw active.
    portfolio_seen: Option<DocId>,
    /// A portfolio's file list is showing in place of this panel (`None`: the panel was
    /// closed), given back when its tab is left.
    portfolio_panel: Option<Option<RightPanel>>,
    pub quick_tool: QuickTool,
    /// Add text or Edit text as last seen up, for [`Self::apply_text_of_put_down_tool`].
    text_tool_up: Option<QuickTool>,
    /// The tool before full screen, given back on leaving it (see [`Self::apply_full_screen`]).
    full_screen_tool: Option<QuickTool>,
    /// Comment author, per-tool colours and widths, pin.
    pub comment_prefs: comments::CommentPrefs,
    /// The colours picked last in the comment tools' colour pickers.
    pub(crate) recent_colours: comments::RecentColours,
    /// The continuations of the colour pickers open on the dialog host.
    pub(crate) colour_picks: colour_picker::ColourPicks,
    pub(crate) hotbar: hotbar::Hotbar,
    /// Preferences ▸ Appearance: light, dark, or as the system says.
    pub theme_preference: craft::theme::ModeChoice,
    /// The suite the Appearance page reads its themes from: an in-memory one, as PdfCraft keeps
    /// its own appearance in its settings rather than in the suite's shared selection.
    pub(crate) suite: craft::theme_store::SuiteClient,
    /// The reading-colours preference (Preferences ▸ Reading colours): applied to every open
    /// document, and documents open with it (Acrobat's Replace Document Colors).
    pub reading_colors: pdfcraft_render::ReadingColors,
    /// The last custom reading colours (Preferences ▸ Reading colours ▸ Custom), kept while a
    /// preset or Off is chosen, so choosing Custom again brings them back.
    pub custom_reading_colors: Option<pdfcraft_render::ReadingParams>,
    /// App-wide page decoration only; never part of a PDF edit or render request.
    pub show_page_edge_shadows: bool,
    /// View ▸ Show/Hide ▸ Rulers: horizontal and vertical rulers around the page area.
    pub show_rulers: bool,
    /// How far a mouse-wheel notch scrolls.
    pub scroll_speed: scroll_speed::ScrollSpeed,
    /// Preferences ▸ Invert middle-button drag: the middle button's pan or auto-scroll moves the
    /// view the other way. Off by default.
    pub invert_middle_drag: bool,
    /// Preferences ▸ Animation effects: on, off, or as the system's animation setting says.
    pub animation_effects: craft::theme::MotionChoice,
    /// Preferences ▸ Esc leaves full screen (on by default). Off, only ⌘L / Ctrl+L leaves it, as
    /// for a kiosk display; Esc still closes the find bar and the like.
    pub full_screen_escape_exits: bool,
    /// Preferences ▸ Full screen fills the screen with one page at a time (on by default). Off,
    /// full screen keeps the normal page display and the reading position.
    pub full_screen_fill: bool,
    /// Interface language preference: `auto` (follow the system) or a code from [`i18n::LANGUAGES`].
    pub language: String,
    /// Preferences ▸ Interface size as a factor, or `None` for the usual size.
    pub ui_scale: Option<f32>,
    /// The current graphics driver requires native decorations to keep pointer and paint coordinates aligned.
    pub requires_native_frame: bool,
    /// Preferences ▸ Use system title bar.
    pub title_bar_choice: craft::window::policy::TitleBarPref,
    /// The title-bar choice last handed to the window host, so the frame policy runs only when the
    /// choice changes. The policy reads the platform (on Linux a fresh Wayland connection, config
    /// files and, on GNOME, a `gsettings` process), which is far too slow to repeat every frame.
    pub(crate) applied_title_bar: Option<craft::window::policy::TitleBarPref>,
    /// Preferences: bake Fill & Sign marks into the page when saving. Off, so a normal save stays editable.
    pub flatten_fill_sign_on_save: bool,
    /// Ask on the first save after Fill & Sign places a signature or initials whether to lock
    /// them into the page (#2149). Off once the user says not to ask again.
    pub ask_to_lock_signatures: bool,
    /// Documents with a Fill & Sign signature placed since their last save, asked about on
    /// saving (#2149). Not part of the recovery data: a recovered document isn't asked.
    pub(crate) placed_signatures: std::collections::HashSet<pdfcraft_engine::DocId>,
    /// A save waiting behind the Lock signatures question.
    pub(crate) pending_lock: Option<editing::PendingLock>,
    /// The document whose lock question was just answered: the save that follows the answer
    /// doesn't ask again. The placed-signature mark itself stays until that save succeeds, so a
    /// save that fails or is cancelled asks again next time.
    pub(crate) lock_answered: Option<pdfcraft_engine::DocId>,
    /// Point size for new Fill & Sign text and dates, kept across launches.
    pub fill_text_size: f64,
    pub fill_tool: fill_sign::FillTool,
    /// Colour for new Fill & Sign text and dates, kept across launches.
    pub fill_text_color: [f64; 3],
    /// Border around new Fill & Sign text and dates, in points (0: none), until PdfCraft quits:
    /// each launch starts from [`Self::fill_text_default`].
    pub fill_text_border: f64,
    /// That border's own colour (`None`: the text's).
    pub fill_text_border_color: Option<pdfcraft_engine::Rgb>,
    /// That border's shape (an oval or a circle goes around the text).
    pub fill_text_border_shape: pdfcraft_engine::BorderShape,
    /// The border new Fill & Sign text starts each launch with, kept across launches: what Make
    /// Current Properties Default last took from typed text (none at first).
    pub fill_text_default: fill_sign::TextBorder,
    /// The update check, its prompt and the self-update.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) updater: craft::update::updater::Updater,
    /// The desktop app asks for a newer release once it has started (Preferences permitting).
    pub(crate) startup_check: bool,
    /// Lists the Print dialog's printers in the background (the desktop app sets it; see
    /// [`PrinterSource`]).
    pub printer_source: Option<PrinterSource>,
    /// Where Properties… reads a printer's driver options: the spooler's unless a test stands in.
    pub options_source: Option<OptionsSource>,
    /// Where a printer's configured default paper comes from: DEVMODE / driver settings unless a test stands in.
    pub default_paper_source: Option<DefaultPaperSource>,
    /// Where a printer's supported paper sizes come from: driver capabilities unless a test stands in.
    pub printer_papers_source: Option<PrinterPapersSource>,
    /// What print jobs go to: the system spooler unless a test stands in ([`Spooler`]).
    pub spooler: Option<Spooler>,
    /// Driver dialog override for hosts and tests.
    pub driver_dialog: Option<DriverDialog>,
    /// Reads the picked printer's two-sided support in the background (the desktop app sets it;
    /// see [`TwoSidedSource`]). Without one the dialog goes by the printer list alone.
    pub two_sided_source: Option<TwoSidedSource>,
    // A browser has no background print work: the type is empty there.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) print_tasks: print_ui::PrintTasks,
    pub palette_open: bool,
    pub all_tools_expanded: bool,
    /// The All tools view fills the workspace (its sidebar's expand button).
    pub all_tools_full: bool,
    pub all_tools_query: String,
    /// The tab that showed when the expanded All tools view opened ([`Self::shown_tab`]). Another
    /// tab coming to the front (Home, a document, Combine files) puts the view away.
    all_tools_tab: (Option<DocId>, bool),
    pub recent: Vec<RecentFile>,
    /// How many recent files to keep, 0 for no list (Preferences ▸ Documents and view, #5572).
    pub recent_limit: usize,
    /// Home's recent files as cards or as a list.
    pub recent_view: craft::ui::shell::RecentView,
    /// Home's recent files' order.
    pub recent_sort: craft::ui::shell::RecentSort,
    /// Preferences: reopen the files that were open when PdfCraft last closed (#442).
    pub reopen_last_session: bool,
    /// Restore last view settings when reopening documents (Preferences ▸ Documents and view;
    /// #1767): the page, zoom and page display a file was last shown with. On by default.
    pub restore_last_view: bool,
    /// How files were last shown, most recent first (see `last_view`).
    pub last_views: Vec<last_view::LastView>,
    /// The files open when PdfCraft last closed, read from the settings for
    /// [`PdfCraftApp::reopen_last_files`].
    pub last_session: craft::platform::session::Session,
    /// What a quit that closes unsaved tabs one by one began with.
    session_keeper: craft::platform::session::SessionKeeper,
    /// Preferences: reload a document when its file changes on disk (#431).
    pub reload_changed_files: bool,
    /// Preferences: ask for a newer release when the desktop app starts (#5737). Off, the app
    /// asks only from Help ▸ Check for updates.
    pub update_check_at_start: bool,
    /// Local calendar day on which an available update was last shown.
    pub(crate) last_update_prompt_day: Option<(i64, u32, u32)>,
    /// Optional host cleanup invoked once in `eframe::App::on_exit` (e.g. Nightly session record).
    pub at_exit: Option<Box<dyn FnOnce()>>,
    /// Preserve the normal Win32 placement if eframe saved a minimized window.
    #[cfg(target_os = "windows")]
    pub save_window_placement: Option<Box<WindowPlacementSaver>>,
    /// Keeps the undecorated window's OS frame from offsetting its content and pointer (Windows,
    /// integrated title bar). Called once per frame, before the frame's input is read.
    #[cfg(target_os = "windows")]
    pub window_frame: Option<Box<dyn FnMut()>>,
    /// Raises a detached viewport by the native handle tracked by the window host.
    #[cfg(target_os = "windows")]
    pub raise_document_window: Option<fn(isize) -> bool>,
    /// Brings the window forward for files from another launch, or flashes its taskbar button,
    /// and says whether it found the window. If unavailable, request attention instead of
    /// `ViewportCommand::Focus`, which presses Left Alt system-wide (#10340). Called on the UI thread.
    #[cfg(target_os = "windows")]
    pub raise_window: Option<Box<dyn FnMut() -> bool>>,
    /// Native launch time, consumed after the first UI pass for startup diagnostics.
    pub startup_time: Option<std::time::Instant>,
    #[cfg(target_os = "macos")]
    metal_fullscreen: app::MetalFullscreen,
    /// Preferences: tell the user, above the pages, that a document is secured (its security
    /// settings restrict changes). Off only hides that notice (#4035); kept in the settings.
    pub show_secured_notice: bool,
    /// Preferences: draw the validation outline and mark over signed signature widgets. Off
    /// leaves the signer's own appearance uncovered; validation and the Signatures panel are
    /// unchanged (#4221). Kept in the settings.
    pub show_signature_badges: bool,
    /// Preferences: web and email addresses written as plain page text open on a click, like
    /// links (#4207).
    pub text_links: bool,
    pub(crate) selection_footer_percent: u8,
    /// Preferences: open every document at Default zoom and Default page display, whatever
    /// layout or zoom it asks for (#1618).
    pub always_default_view: bool,
    /// Open documents' files, watched for changes on disk.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) watch: craft::platform::watch::FileWatch<DocId>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) watch_changes: Vec<craft::platform::watch::Changed<DocId>>,
    // PLAN: assumed Option<DocId>, the document whose changed file waits to be reloaded (pdf-shell-w14).
    /// A document whose changed file waits to be reloaded.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) reload_request: Option<DocId>,
    /// Opened files read and prepared off the UI thread, by open token.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) opens: Queue<u64, open_worker::ResultKind>,
    #[cfg(not(target_arch = "wasm32"))]
    pending_opens: Vec<PendingOpen>,
    /// The open retrying a closed password prompt's file with its password: replies behind it
    /// wait for it.
    #[cfg(not(target_arch = "wasm32"))]
    password_retry: Option<u64>,
    /// Named destinations being looked up off the UI thread: reading a large document's name tree
    /// takes a noticeable moment.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) named_destinations: Queue<DocId, Option<(usize, pdfcraft_render::DestView)>>,
    /// The documents a lookup in `named_destinations` is for, and the name asked.
    #[cfg(not(target_arch = "wasm32"))]
    pending_destinations: Vec<PendingDestination>,
    #[cfg(not(target_arch = "wasm32"))]
    opening_notice: Option<OpeningNotice>,
    #[cfg(not(target_arch = "wasm32"))]
    next_open_token: u64,
    /// Explicit CLI layout waits for flagged launch opens, never targeting restored tabs.
    #[cfg(not(target_arch = "wasm32"))]
    launch_layout: Option<(craft::pages::PageDisplay, bool)>,
    /// The last successful launch open, which an explicit layout goes to once all launch files settle.
    #[cfg(not(target_arch = "wasm32"))]
    launch_display_target: Option<DocId>,
    /// Saved groups of session files skipped because a named launch will open them.
    #[cfg(not(target_arch = "wasm32"))]
    launch_groups: Vec<(String, last_session::OpenGroup)>,
    /// The file picks asked of the host's file service and not answered yet.
    pub(crate) picks: app::picks::Picks,
    /// Where a save that asks first (Save As, a replace question) stands. The web saves through the
    /// browser's own picker instead ([`editing::save::PendingSave`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) save_flow: craft::dialogs::save::SaveFlow<DocId>,
    /// A save waiting for the answer to a question it asked.
    pub(crate) pending_save: Option<editing::save::PendingSave>,
    /// Folders pinned to Home, and what they held when last listed.
    pub pinned: folders_ui::PinnedFolders,
    /// The pinned folders being listed off the UI thread.
    pub(crate) pinned_jobs: Queue<(), Vec<folders_ui::FolderListing>>,
    /// The recent files restored from settings, checked off the UI thread (#5682).
    recent_check: persist::recent_check::RecentCheck,
    /// Tools pinned to Home, in user-defined order.
    pub pinned_tools: Vec<String>,
    /// Form script messages waiting for a notice, in the order the scripts showed them, so every
    /// one is seen (#4294).
    pub script_messages: std::collections::VecDeque<pdfcraft_engine::js::Message>,
    /// Form script messages the waiting queue had no room for, since a notice last said how many.
    pub script_messages_dropped: u64,
    /// The form script message a notice shows now, drawn with its title and icon (#4293).
    pub(crate) script_shown: Option<js_ui::ScriptShown>,
    /// The notice that a form script failed, waiting for the notice on screen: the latest action's first error,
    /// clipped ([`Self::note_script_failure`]).
    pub script_failure: Option<ScriptFailure>,
    /// The error the failure notice on screen quotes: put back to wait if the card limit drops it before its time.
    pub(crate) script_failure_shown: Option<ScriptFailure>,
    /// The notices posted since the last pass, which `notices::show` hands to the toast service.
    pub(crate) posted_notices: Vec<craft::ui::notices::PostedNotice>,
    /// The text of the last refused edit's notice, for a dialog that shows the refusal in place.
    pub(crate) last_edit_refusal: Option<String>,
    /// The notice center that posts them and shows the cards.
    pub(crate) notices: craft::ui::notices::NoticeCenter,
    /// The changes to progress cards made since the last pass, which `notices::show` applies in order.
    pub(crate) progress_requests: Vec<notices::ProgressRequest>,
    /// The progress card of each background job that shows one.
    pub(crate) progress_cards: std::collections::HashMap<crate::notices::ProgressKey, craft::ui::runtime::toast::ToastId>,
    pub password_prompt: Option<PasswordPrompt>,
    /// Commands requested while opening files, retained across dialogs and native pickers.
    pub(crate) open_commands: std::collections::VecDeque<(DocId, state::OpenCommand)>,
    pub(crate) running_open_commands: bool,
    /// Whole-document text copies (#2639) reading their pages off the UI thread.
    pub(crate) text_copies: Queue<DocId, state::CopyStep>,
    pub(crate) clipboard_copy_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub(crate) text_copy_generation: u64,
    /// `text_copies` has no lanes (the web): the app runs its job itself, a page read per pass
    /// ([`PdfCraftApp::drain_text_copies`]).
    pub(crate) text_copies_inline: bool,
    /// Reveal-in-file-manager calls, which can block on a slow mount; their failures are shown by `drain_reveals`.
    pub(crate) reveal_jobs: Queue<std::path::PathBuf, Result<(), String>>,
    pub unlock_prompt: Option<UnlockPrompt>,
    /// Standard, full screen with the menu bar, or full screen.
    pub screen_mode: craft::ui::shell::ScreenMode,
    /// The mode full screen mode (⌘L) was entered from, given back on leaving it, so a window
    /// already full screen with its menu bar (F11) stays so.
    screen_mode_before_full_screen: craft::ui::shell::ScreenMode,
    /// Saves documents through a connected embedding page instead of the browser picker.
    pub host_save: Option<HostSaveFn>,
    /// Reports unsaved work, or an open OCR review, to the embedding page (web, see [`HostDirtyFn`]).
    pub host_dirty: Option<HostDirtyFn>,
    /// Requests from the operating system, polled at the start of every frame's logic (macOS Apple
    /// events: files opened from the Finder, Open With or the Dock, and quit).
    pub os_events: Option<Box<dyn Fn()>>,
    /// The "save changes?" questions of a closing tab or a quit, asked one document at a time.
    pub(crate) close_guard: Option<craft::quit::CloseGuard<DocId>>,
    /// The open `UnsavedChangesDialog` belonging to `close_guard`, kept across a frame panic.
    pub(crate) close_guard_dialog: Option<craft::ui::dialog::DialogId>,
    /// Original values and document revision for the editable Properties tabs.
    pub(crate) props_session: Option<properties_session::Draft>,
    /// The rows of Properties ▸ Fonts, read by the dialog each pass: the fonts are read when that tab is shown.
    pub(crate) props_fonts: std::sync::Arc<std::sync::Mutex<Vec<craft::ui::patterns::form_dialogs::PropertyRow>>>,
    /// Summarize Comments: sort order.
    pub summary_sort: pdfcraft_engine::SummarySort,
    /// The Summarize Comments dialog, while it is open.
    pub(crate) summarize_dialog: Option<craft::ui::dialog::DialogId>,
    /// The signing dialogs' state.
    pub sign_draft: Option<SignDraft>,
    /// A dynamic form's preSign step, run when signing a field began: the document and its undo
    /// depth after the step. Taken back if signing ends without a signature.
    pub(crate) presign: Option<(DocId, usize)>,
    /// Digital ID files the user has created or added.
    pub digital_ids: Vec<DigitalIdEntry>,
    /// Signatures panel: expanded entries (field names).
    pub sig_open: craft::ui::list::OpenSet<String>,
    /// Accessibility Checker: options, the last check, and rules skipped by hand.
    pub a11y_options: a11y_ui::A11yOptions,
    /// Scan & OCR: the Recognize Text choices and the running job.
    pub ocr_draft: ocr_ui::OcrDraft,
    pub ocr_run: Option<ocr_ui::OcrRun>,
    pub ocr_batch: Option<std::sync::Arc<JobCount>>,
    /// Pages being recognized, by document.
    pub(crate) ocr_runs: Queue<DocId, Result<Vec<pdfcraft_engine::ocr::OcrPage>, String>>,
    /// Recognize Text in Multiple Files: the batch's summary.
    pub(crate) ocr_batches: Queue<(), String>,
    /// The web build's files being read in Web Workers (progress in `ocr_batch`).
    #[cfg(target_arch = "wasm32")]
    ocr_web_batch: Option<ocr_web::Batch>,
    /// The web build's files chosen before the text recognition models were downloaded, with
    /// the settings they were chosen with: read once the models are ready.
    #[cfg(target_arch = "wasm32")]
    ocr_web_waiting: Option<ocr_ui::WaitingFiles>,
    /// Scan & OCR ▸ Correct recognized text: the OCR Verify screen (its state, never persisted).
    pub ocr_verify: ocr_verify::OcrVerify,
    /// The OCR Verify screen's runs and re-reads.
    pub(crate) verify_jobs: Queue<ocr_verify::VerifyJob, ocr_verify::VerifyDone>,
    /// Frames in a row whose logic or drawing panicked, and whether this frame's did
    /// (`frame_guard`, #3914).
    panicking_frames: u32,
    frame_panicked: bool,
    /// The last `logic` ran without a `ui` after it yet (eframe skips `ui` while the window is
    /// hidden).
    logic_without_ui: bool,
    /// Tests: the part of the next frame that panics on purpose.
    #[cfg(test)]
    panic_next: Option<frame_guard::FramePart>,
    /// Action Wizard: the user's actions and the running action.
    pub custom_actions: Vec<pdfcraft_engine::actions::Action>,
    pub action_run: Option<std::sync::Arc<JobCount>>,
    pub(crate) action_jobs: actions_ui::ActionJobs,
    /// Standards ▸ PDF/A: the level.
    pub pdfa: standards_ui::PdfaState,
    /// Compare files: the chosen older document and the last result.
    pub compare_old: Option<DocId>,
    /// The Compare Files dialog's Pages field: the new file's pages to compare, empty for all.
    pub compare_pages: String,
    pub compare: Option<compare_ui::CompareState>,
    /// The JavaScript console.
    pub js_console: js_ui::JsConsole,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) script_pending: Option<script_dialog::Pending>,
    /// The JavaScript dialog open (the console, the document's scripts), if any.
    pub js_dialog: Option<js_dialogs::JsDialog>,
    pub a11y: a11y_ui::A11yState,
    pub(crate) tags_state: tags_ui::State,
    /// Rules skipped by hand, for the document they were skipped in.
    pub a11y_skipped: std::collections::HashSet<(DocId, pdfcraft_engine::a11y::Rule)>,
    /// List the OS key store's signing identities among the digital IDs (the desktop app).
    pub os_key_store_ids: bool,
    pub cert_viewer: Option<sign_ui::CertViewer>,
    /// The last space audit, written by its job and read by the dialog.
    pub space_audit: std::sync::Arc<std::sync::RwLock<Vec<pdfcraft_engine::optimize::SpaceUse>>>,
    /// The document and edit generation `space_audit` was measured from.
    pub(crate) space_audit_of: Option<(DocId, u64)>,
    /// A measure is running and `space_audit` holds nothing of the active document's yet: the dialog says it is measuring.
    pub(crate) space_audit_pending: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(crate) space_audit_jobs: optimize_ui::SpaceAuditJobs,
    /// Combine files: the files staged so far.
    pub combine_draft: Vec<combine_ui::CombineFile>,
    /// The combine list's field-name conflict preview (computed once per list, never saved).
    pub combine_conflicts: combine_ui::ConflictPreview,
    /// The Combine files tab: whether it is open, shown, its selection and undo history.
    pub combine_tab: combine_ui::CombineTab,
    /// The Combine files table's column order and widths (kept in the settings).
    pub combine_columns: craft::ui::contract::ColumnLayout,
    /// Combine files as thumbnails or as the table (kept in the settings).
    pub combine_view: combine_ui::CombineView,
    /// How large the Combine grid draws its cards (1.0 = the usual; kept in the settings).
    pub combine_zoom: f64,
    /// How large Organize pages draws its grid, for every document (1.0 = the usual; kept in
    /// the settings).
    pub organize_zoom: f64,
    /// Images waiting for the resolution choice (released on cancel).
    pub image_import: Option<create_ui::ImageImport>,
    /// The custom stamp library.
    pub custom_stamps: Vec<stamps_ui::CustomStamp>,
    /// Create custom stamp, while it is open.
    pub(crate) stamp_dialog: Option<stamps_ui::CreateStampDialog>,
    /// The running optimization (Optimize PDF ▸ Advanced optimization).
    pub optimize_run: Option<optimize_ui::OptimizeRun>,
    /// Last confirmed Reduce File Size quality.
    reduce_quality: pdfcraft_engine::optimize::ReduceQuality,
    /// The document the quality chooser was opened for.
    reduce_target: Option<pdfcraft_engine::DocId>,
    pub(crate) optimize_jobs: optimize_ui::OptimizeJobs,
    /// Scan & OCR ▸ Enhance scanned file: the dialog's choices and the running clean-up.
    pub scan_clean_draft: scan_clean_ui::ScanCleanDraft,
    pub scan_clean_run: Option<scan_clean_ui::ScanCleanRun>,
    pub(crate) scan_cleans: Queue<DocId, Result<pdfcraft_engine::scan_clean::ScanCleaned, pdfcraft_engine::EditError>>,
    /// Pages copied or cut in Organize Pages, ready to paste (into any document).
    pub page_clipboard: Option<PageClip>,
    /// Copied comments (XFDF), to paste into this or another document (M14).
    pub comment_clipboard: Option<CommentClip>,
    /// Objects copied together in Edit a PDF, to paste into this or another document (#5989).
    pub object_clipboard: Option<pdfcraft_engine::ObjectClipboard>,
    /// What copying them put on the system clipboard (see [`app::ObjectClipMark`]).
    pub(crate) object_clip_mark: app::ObjectClipMark,
    /// The last snapshot (width, height, RGBA), also put on the clipboard.
    pub last_snapshot: Option<(u32, u32, pdfcraft_render::Pixels)>,
    /// What `last_snapshot` was taken of: (document, page, rectangle in page view points).
    last_snapshot_of: Option<(DocId, usize, [f32; 4])>,
    /// The last image copied with Copy Image (width, height, straight RGBA), also put on the
    /// clipboard.
    pub last_copied_image: Option<(u32, u32, Vec<u8>)>,
    /// The last image copied in its original format (file name, bytes), also put on the
    /// clipboard as a file.
    pub last_copied_file: Option<(String, Vec<u8>)>,
    /// The clipboard every copy and paste goes through.
    pub(crate) clipboard: craft::platform::clipboard::Clipboard,
    /// The active native backend uses the focused Wayland seat for clipboard transfers.
    #[cfg(target_os = "linux")]
    pub(crate) wayland_clipboard: bool,
    /// Page Properties: which pages, and the tab order they have.
    pub page_props_draft: Option<PagePropsDraft>,
    /// Delete pages: the document and pages the confirmation dialog would delete.
    pub delete_pages_draft: Option<DeletePagesDraft>,
    /// Prepare a form ▸ Preview: fill the form instead of editing its fields.
    pub form_preview: bool,
    /// Where autosaves go (`None`: autosave off, e.g. on the web and in tests).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) recovery: Option<std::sync::Arc<craft::platform::autosave::RecoveryStore>>,
    /// Copies an earlier run left, offered for recovery (none on the web, which keeps no recovery folder).
    pub(crate) recovered: Vec<craft::platform::autosave::RecoveryEntry>,
    /// When each document is due for its next autosave.
    pub(crate) autosave: craft::platform::autosave::Autosave,
    /// A native host keeps the shared engine alive while document windows come and go.
    pub(crate) managed_windows: bool,
    pub(crate) detached_document_window: bool,
    /// Why the native host cannot offer tab detachment in this window.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) document_windows_block: Option<tab_windows::DocumentWindowsBlock>,
    pub(crate) document_window_count: usize,
    /// Currently open windows; the hidden event-loop window still reserves detach capacity.
    pub(crate) open_document_window_count: usize,
    pub(crate) window_close_requested: bool,
    pub(crate) window_close_ready: bool,
    /// During an application-wide quit, individual save decisions must not close tabs.
    /// Keep the working bytes for each approved discard so an edit invalidates it.
    pub(crate) deferred_window_quit: Option<Vec<(pdfcraft_engine::DocId, std::sync::Arc<Vec<u8>>)>>,
    pub(crate) detach_request: Option<(u64, Option<egui::Pos2>)>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) window_open_requests: Vec<tab_windows::WindowOpenRequest>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) window_open_paths: tab_windows::PendingWindowPaths,
    /// Recovered documents whose path came from a recovery sidecar and no save has confirmed
    /// yet: their first Save asks where, starting at that path, instead of writing it (#3923).
    recovered_paths: std::collections::HashSet<DocId>,
    /// The Mark-of-the-Web (#3990) of documents that have no file to read it from: a PDF
    /// attachment opened in a tab records its parent's zone, or the Internet zone, and the files
    /// Save, Split and Extract write from it carry that zone (#7888). Empty off Windows.
    pub(crate) attachment_zones: std::collections::HashMap<DocId, Vec<u8>>,
    /// Tabs opened from a PDF attachment. They have no file of their own, so an embedding page
    /// is asked for a new one on every Save: it cannot tell their bytes from the outer file's.
    pub(crate) attachment_tabs: std::collections::HashSet<DocId>,
    /// The "Recognize text" steps Edit ran by itself, in any open document. Undoing one says how
    /// to get the text back, since Edit won't read the page again and the user never asked for it
    /// (#6655). Kept by the step's identity, which stays the same while older steps are dropped
    /// and in every view of the document. Marks of steps no open document holds any more are
    /// let go when the next automatic recognition is recorded, not before (a step id is never
    /// reused, so a stale mark matches nothing).
    pub(crate) auto_ocr_steps: Vec<pdfcraft_engine::HistoryStep>,
    /// The native menu bar (macOS), while it is installed; the in-window bar shows otherwise.
    pub(crate) native_menu: Option<craft::menu::NativeMenu>,
    /// The in-window menu bar's model, kept across passes so its revision moves only when a menu changed.
    pub(crate) window_menu_bar: craft::ui::contract::Tracked<craft::menu::MenuBar>,
    /// The window title last sent to the platform.
    pub window_title: String,
    /// The web page's title last set: the window title, but always with the file's name.
    pub page_title: String,
    /// The UI control channel, when enabled (`--control`; off by default).
    control: Option<craft::automation::ControlChannel>,
    /// The control server, while it listens (the desktop app's `--control`).
    #[cfg(not(target_arch = "wasm32"))]
    control_server: Option<craft::automation::server::Listening>,
    /// Changes whenever what injected input aims at changes, so the control channel withdraws
    /// input aimed at what was there before.
    pub(crate) control_epoch: u64,
    /// Agents in the open window, while the ArtCraft Launcher's switch may let them in.
    #[cfg(not(target_arch = "wasm32"))]
    agents: Option<Box<agents::Agents>>,
    /// The agent folders the agents link's requests run with (`None`: the control channel is the
    /// launch options' and runs unconfined, as before).
    agent_guard: Option<agent_scope::Guard>,
    /// The agent folders `agent_guard` holds requests to (`agents.call` checks them).
    #[cfg(not(target_arch = "wasm32"))]
    agent_folders: Option<craft::control::agents::AgentFolders>,
    /// The agent folders an agent's request leaves in force while the input it queued is handled.
    agent_input: Option<app::AgentInput>,
    /// The old guard for commands already fired before queued agent input was cancelled.
    retired_agent_command_guard: Option<agent_scope::Guard>,
    /// Bookmarks copied or cut in the Bookmarks panel, with their subtrees, ready to paste into
    /// any document. Destinations are page indices.
    pub bookmark_clipboard: Option<Vec<pdfcraft_engine::OutlineNode>>,
    /// Word Count's options, kept between showings.
    pub(crate) word_count_options: word_count_ui::WordCountOptions,
    pub printer_marks_draft: printer_marks_ui::PrinterMarksDraft,
    pub convert_colours_draft: convert_colours_ui::ConvertColoursDraft,
    pub hairlines_draft: hairlines_ui::HairlinesDraft,
    /// New bookmarks from text styles dialog state (#1693).
    pub text_style_draft: bookmark_styles_ui::TextStyleDraft,
    /// Set Page Boxes dialog state.
    pub boxes_draft: pageboxes::BoxesDraft,
    /// Header & footer / watermark / background dialog state.
    pub marks_draft: marks_ui::MarksDraft,
    /// The Update dialogs' preview page without the marks they replace.
    pub(crate) marks_preview: Option<marks_ui::MarksPreview>,
    /// An attachment's Edit description dialog, and what it was opened for.
    pub(crate) attachment_description: Option<(craft::ui::dialog::DialogId, dialogs::attachment_description::AttachmentOpen)>,
    /// The document the Scale pages dialog was opened over.
    pub(crate) page_scale_doc: Option<DocId>,
    /// A scaling waiting on the shared-measuring-scale question.
    pub(crate) page_scale_shared: Option<dialogs::page_scale_shared_ui::Pending>,
    /// Export dialog settings.
    pub export_draft: export_ui::ExportDraft,
    /// Per-document export folders chosen earlier in this run, keyed by document path.
    /// In-memory only: never persisted across runs (#9214).
    pub(crate) export_folders: std::collections::HashMap<std::path::PathBuf, std::path::PathBuf>,
    /// A running export's progress.
    export_status: Option<std::sync::Arc<JobCount>>,
    pub(crate) export_jobs: export_ui::ExportJobs,
    /// The saved Fill & Sign signature and initials (drawn, typed or an image).
    pub signature: Option<craft::review::SavedSignature>,
    pub initials: Option<craft::review::SavedSignature>,
    /// What visible digital signatures show on their left.
    pub sign_graphic: sign_ui::SignGraphic,
    /// The Comment Properties dialog, while it is open.
    pub comment_props: Option<comment_props::CommentPropsDialog>,
    pub redact_prefs: RedactPrefs,
    /// The Redaction Tool Properties kept for the next run (what the last OK with "Make
    /// properties default" ticked left).
    pub redact_defaults: RedactPrefs,
    /// Redaction Tool Properties, while it is open: the values before it opened, for Cancel.
    pub redact_props: Option<RedactPrefs>,
    pub redact_search: RedactSearchDraft,
    /// Find text to redact, while it is open.
    pub(crate) redact_search_open: bool,
    /// Remove hidden information, while it is open.
    pub hidden_draft: Option<HiddenDraft>,
    pub print_draft: PrintDraft,
    /// The picture each page placed on the print preview's sheet is drawn with, last pass. Tests read it to check that
    /// a document's preview shows its own pages (#9169).
    pub print_preview_pictures: Vec<Option<egui::TextureId>>,
    /// The style new text gets (Edit a PDF ▸ Format text).
    pub text_style: pdfcraft_engine::AddedText,
    /// PDF font resource names are local to a document and page.
    pub(crate) text_font_page: Option<(DocId, usize)>,
    /// Edit a PDF shows its More tools.
    pub(crate) edit_more: bool,
    /// The file Replace pages takes its pages from, once picked.
    pub(crate) replace_source: Option<std::sync::Arc<dialogs::page_dialogs::ReplaceSource>>,
    /// The fonts installed on this machine, for Add text and font embedding (desktop).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) document_fonts: Option<files::InstalledFonts>,
    /// The installed fonts being listed off the UI thread.
    pub(crate) font_scan: Queue<(), Vec<pdfcraft_engine::text_fonts::FontFile>>,
    /// Web links the app asked the system to open, waiting for the pass that hands them to the
    /// runtime.
    pub(crate) pending_urls: Vec<String>,
    /// A file the user opened, or a dialog or document that came up, since the app started: the
    /// browser's startup `?file=` download then opens in the background instead of in front
    /// (#171).
    pub(crate) startup_superseded: bool,
    /// Files that arrived as bytes through the intake (the browser's startup `?file=` download, a
    /// host's file), held while a prompt, dialog or open is under way so that they don't take its
    /// place.
    pub(crate) startup_files: Vec<(String, std::sync::Arc<[u8]>)>,
    /// The home screen's community card was closed; it comes back next launch (not remembered).
    pub community_card_closed: bool,
    /// Embedded mode (web iframe with `?embedded`): hides external community links (#2490).
    pub embedded: bool,
    /// What draws the window, for the About window's Copy button (`GPU, name (backend, type)`); the host
    /// sets it once the graphics are up, and a headless run leaves it unknown.
    pub renderer: Option<String>,
    /// The commit and the UTC build date (`YYYY-MM-DD`) this build records, for the same button; the host sets
    /// them (the engine can't read them without being rebuilt on every commit), and a build that records none
    /// leaves them out.
    pub build_commit: Option<String>,
    pub build_date: Option<String>,
    /// The version the running app gives for itself (a nightly's own version string), for the same button;
    /// the host sets it, and a host that gives none reads as the release version.
    pub build_version: Option<String>,
    /// A document asked to open this address; the user hasn't answered yet (#90, #91).
    pub pending_link: Option<PendingLink>,
    /// A document just opened asks for its window to fit its first page or to be centred
    /// (`FitWindow`, `CenterWindow`): done once the page is laid out.
    pub pending_window: Option<viewer_prefs::PendingWindow>,
    /// A local GoToR or Launch target waiting for approval, before any target-file I/O (#1364).
    pub pending_remote_link: Option<PendingRemoteLink>,
}

/// Host hook invoked immediately after eframe writes its native window settings.
#[cfg(target_os = "windows")]
pub type WindowPlacementSaver = dyn Fn(&mut dyn eframe::Storage);
