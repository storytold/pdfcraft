use super::state::{DocumentCopyJob, LeftPanel, LinkOrigin, Mode, PasswordPrompt, PendingLink, QuickTool, RecentFile, RightPanel, UnlockPrompt};
#[cfg(not(target_arch = "wasm32"))]
use super::state::{OpenOutcome, OpenRequest, PendingRemoteLink};
#[cfg(not(target_arch = "wasm32"))]
use super::{APP_INFO, PendingDestination, PendingOpen, UPDATE_APP, open_worker, recovery};
use super::{
    CommentClip, DocId, DocView, PdfCraftApp, PrintDraft, PropsTab, RedactPrefs, RedactSearchDraft, Session, a11y_ui, actions_ui, canvas, chrome,
    combine_ui, comments, content_ui, dialogs, edit_text_ui, export_ui, fill_sign, i18n, measure_ui, object_ui, ocr_ui, ocr_verify, panes, persist,
    prepare, print_paper, print_ui, rename_ui, scan_clean_ui, scroll_speed, side_panels, sign_ui, stamps_ui, ui_scale, workflows,
};

use std::hash::Hash;
use std::path::PathBuf;
use std::sync::Arc;

use craft::host::queue::{JobQueue, QueueOptions};
use craft::host::{Host, Wake};
use craft::platform::autosave::Autosave;
#[cfg(not(target_arch = "wasm32"))]
use craft::platform::autosave::RecoveryStore;
use craft::platform::clipboard::Clipboard;
use craft::platform::open::FileIntake;
use craft::ui::runtime::env::{RootEnv, Scale, WheelSpeed};
#[cfg(not(target_arch = "wasm32"))]
use craft::ui::shell::embed;

mod clipboard;
mod commands;
mod control;
mod files;
mod frame;
mod input;
mod keys;
mod links;
#[cfg(any(target_os = "macos", test))]
mod metal_fullscreen;
pub(crate) mod picks;
mod prefs;
// Reloading a document whose file changed on disk; the web watches no files.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod reload;
pub mod settings;
mod window;
#[cfg(target_os = "macos")]
pub(crate) use metal_fullscreen::MetalFullscreen;

pub(crate) use clipboard::{ObjectClipMark, copy_refused, print_refused};
pub(crate) use control::AgentInput;
pub(crate) use files::same_file;
pub(crate) use prefs::{MAX_AUTHOR_CHARS, date_text_for_pdf};

/// Where the update check asks for the newest release, in place of GitHub (tests).
#[cfg(not(target_arch = "wasm32"))]
pub type UpdateSource = craft::update::updater::CheckSource;

/// The services [`PdfCraftApp::with_host`] builds the app over: the real ones from
/// [`AppServices::system`], or a test's (`Wake::none()`, an inline watch).
pub struct AppServices {
    wake: Wake,
    clipboard: Clipboard,
    recovery_dir: Option<PathBuf>,
    #[cfg(not(target_arch = "wasm32"))]
    updater: craft::update::updater::Updater,
    intake: FileIntake,
    #[cfg(not(target_arch = "wasm32"))]
    watch: craft::platform::watch::FileWatch<DocId>,
}

impl AppServices {
    /// `wake` asks for a frame; `recovery_dir` is where autosaves go (`None`: autosave off);
    /// `update_source` answers the update check in place of GitHub (`None`: GitHub); `intake`
    /// holds the files to open; `watch` reports changes to open documents' files.
    pub fn new(
        wake: Wake,
        clipboard: Clipboard,
        recovery_dir: Option<PathBuf>,
        #[cfg(not(target_arch = "wasm32"))] update_source: Option<UpdateSource>,
        intake: FileIntake,
        #[cfg(not(target_arch = "wasm32"))] watch: craft::platform::watch::FileWatch<DocId>,
    ) -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        let updater = {
            let updater = craft::update::updater::Updater::new(&UPDATE_APP, pdfcraft_engine::build_info::version().to_string());
            match update_source {
                Some(source) => updater.with_source(source),
                None => updater,
            }
        };
        Self {
            wake,
            clipboard,
            recovery_dir,
            #[cfg(not(target_arch = "wasm32"))]
            updater,
            intake,
            #[cfg(not(target_arch = "wasm32"))]
            watch: reload::document_watch(watch),
        }
    }

    /// These services with `updater` in place of the one over the update source: an updater
    /// whose update has already installed (craft-update's `Updater::ready_for_tests`).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_updater(mut self, updater: craft::update::updater::Updater) -> Self {
        self.updater = updater;
        self
    }

    /// The desktop's or the browser's own services, waking `ctx`, reading the files to open from
    /// `intake`.
    pub fn system(ctx: &egui::Context, intake: FileIntake) -> Self {
        let wake = wake_of(ctx);
        #[cfg(not(target_arch = "wasm32"))]
        {
            let clipboard = Clipboard::new(craft::platform::clipboard::SystemClipboard::new());
            let watch = craft::platform::watch::FileWatch::new(wake.clone());
            Self::new(wake, clipboard, recovery::prepare_platform_recovery_dir(), None, intake, watch)
        }
        #[cfg(target_arch = "wasm32")]
        {
            Self::new(wake, clipboard::web_clipboard(ctx), None, intake)
        }
    }
}

/// A wake that asks `ctx` for a frame.
fn wake_of(ctx: &egui::Context) -> Wake {
    let ctx = ctx.clone();
    Wake::new(move || ctx.request_repaint())
}

/// A queue of the app's over the host's jobs, named `name` for its lanes.
fn queue<K: Clone + Eq + Hash + Send + 'static, R: Send + 'static>(host: &Host, wake: &Wake, name: &'static str) -> JobQueue<K, R> {
    JobQueue::new(host.jobs_shared().clone(), wake.clone(), QueueOptions { name, ..QueueOptions::default() })
}

impl PdfCraftApp {
    /// The window's title and, on the web, the page's, from the active document (#3640). Done in
    /// `logic` too, which also runs while the window or browser tab is hidden: a document opened
    /// then (a `?file=` download finishing) still names the page an embedding host reads.
    fn sync_titles(&mut self, ctx: &egui::Context) {
        // The window shows the active document's name (or title, if it asks for that), with •
        // while it has unsaved changes, as the other Craft apps write it (#3640). Unsaved means
        // what closing would ask about, so a draft not yet applied counts too.
        // In split view it names the main pane's document.
        let front = self.pane_front(panes::Place::Main);
        let dirty = front.is_some_and(|i| self.has_unsaved_work(i));
        let mark = if dirty { " •" } else { "" };
        let titled = |name: Option<String>| {
            name.or_else(|| self.combine_showing().then(|| tl!("Combine files").to_owned()))
                .map_or_else(|| "PdfCraft".to_owned(), |name| format!("{name}{mark} — PdfCraft"))
        };
        let title = titled(front.and_then(|i| crate::canvas::tab_label(self, i)));
        // The web page's title is what an embedding host reads to tell which file opened, so it
        // names the file even when the document asks to show its own title.
        let page_title = titled(front.and_then(|i| self.views.get(i)).and_then(|v| self.session.get(v.id)).map(|d| d.name.clone()));
        if title != self.window_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.window_title = title;
        }
        if page_title != self.page_title {
            // eframe's web runner ignores Title: set the page's own.
            #[cfg(target_arch = "wasm32")]
            if let Some(document) = web_sys::window().and_then(|w| w.document()) {
                document.set_title(&page_title);
            }
            self.page_title = page_title;
        }
    }

    /// The app over the desktop's own services, waking `ctx`.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn new(ctx: &egui::Context) -> Self {
        let (intake, _) = FileIntake::new(wake_of(ctx));
        Self::with_intake(ctx, intake)
    }

    /// [`Self::new`] reading the files to open from `intake` (another launch's, the Apple events').
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_intake(ctx: &egui::Context, intake: FileIntake) -> Self {
        let services = AppServices::system(ctx, intake);
        let (files, panels) = craft::dialogs::service::FileService::new(services.wake.clone());
        // An agent's request in the open window reaches only the agent folders, also through the window's own saves.
        let files = crate::confined_files::ConfinedFiles::new(Arc::new(files));
        let host = Host::builder(APP_INFO).files(Arc::new(files)).i18n(i18n::host_catalogs()).build();
        let mut app = Self::with_host(Arc::new(host), services);
        app.file_panels = Some(panels);
        app
    }

    /// The app unit tests start from: the default host (threads run its jobs, pickers answer Cancelled), no
    /// wake-ups, no autosave folder, the GitHub update source, a fresh intake and an inline watch.
    #[cfg(test)]
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn for_unit_tests() -> Self {
        Self::for_unit_tests_on(Arc::new(Host::builder(APP_INFO).build()))
    }

    /// [`for_unit_tests`](Self::for_unit_tests) over `host`, for a test whose jobs or files are scripted.
    #[cfg(test)]
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn for_unit_tests_on(host: Arc<Host>) -> Self {
        let services = AppServices::new(
            Wake::none(),
            Clipboard::new(craft::platform::clipboard::SystemClipboard::new()),
            None,
            None,
            FileIntake::new(Wake::none()).0,
            craft::platform::watch::FileWatch::new(Wake::none()).inline(),
        );
        Self::with_host(host, services)
    }

    /// Installs the framework runtime on a unit test harness's context, as the app's window does,
    /// with a system that opens no OS windows and the interface fonts of English.
    #[cfg(test)]
    pub(crate) fn install_runtime(ctx: &egui::Context) {
        let spec = craft::ui::InstallSpec::new(craft::host::target::ShellInfo::default(), Arc::new(craft::window::system::NoWindows));
        craft::ui::shell::embed::install(ctx, spec, &crate::fonts::ui_fonts(i18n::Lang::EN)).expect("the runtime installs on a fresh context");
    }

    /// The app over `host` and `services`, with no document open: every queue runs on the host's
    /// jobs, so a test passes a host over `ManualJobs` and `ScriptedFiles`.
    pub fn with_host(host: Arc<Host>, services: AppServices) -> Self {
        crate::icons::register();
        let AppServices {
            wake,
            clipboard,
            recovery_dir,
            #[cfg(not(target_arch = "wasm32"))]
            updater,
            intake,
            #[cfg(not(target_arch = "wasm32"))]
            watch,
        } = services;
        #[cfg(not(target_arch = "wasm32"))]
        let store = recovery_dir.and_then(|dir| match RecoveryStore::open(dir) {
            Ok(store) => Some(Arc::new(store)),
            Err(e) => {
                log::warn!("autosave is off: the recovery folder can't be used: {e}");
                None
            }
        });
        #[cfg(not(target_arch = "wasm32"))]
        let recovered = store.as_ref().map(|s| s.leftovers()).unwrap_or_default();
        #[cfg(not(target_arch = "wasm32"))]
        let autosave = Autosave::new(store.is_some().then(|| std::time::Duration::from_secs_f64(recovery::AUTOSAVE_SECS)));
        // The browser keeps no recovery folder: autosave is off on the web, and nothing is offered.
        #[cfg(target_arch = "wasm32")]
        let (recovered, autosave) = {
            let _ = recovery_dir;
            (Vec::new(), Autosave::new(None))
        };
        Self {
            #[cfg(not(target_arch = "wasm32"))]
            // PLAN: assumed open_worker::queue(&Host, Wake) -> JobQueue<u64, ResultKind> (pdf-shell-w13).
            opens: open_worker::queue(&host, wake.clone()),
            #[cfg(not(target_arch = "wasm32"))]
            named_destinations: queue(&host, &wake, "pdfcraft-destinations"),
            #[cfg(not(target_arch = "wasm32"))]
            pending_destinations: Vec::new(),
            pinned_jobs: queue(&host, &wake, "pdfcraft-pinned-folders"),
            recent_check: persist::recent_check::RecentCheck::new(queue(&host, &wake, "pdfcraft-recent-check")),
            text_copies: queue(&host, &wake, "pdfcraft-copy-text"),
            text_copies_inline: cfg!(target_arch = "wasm32"),
            reveal_jobs: queue(&host, &wake, "pdfcraft-reveal"),
            ocr_runs: queue(&host, &wake, "pdfcraft-ocr"),
            ocr_batches: queue(&host, &wake, "pdfcraft-ocr-files"),
            verify_jobs: queue(&host, &wake, "pdfcraft-ocr-verify"),
            action_jobs: queue(&host, &wake, "pdfcraft-actions"),
            space_audit_jobs: queue(&host, &wake, "pdfcraft-space-audit"),
            optimize_jobs: queue(&host, &wake, "pdfcraft-optimize"),
            scan_cleans: queue(&host, &wake, "pdfcraft-scan-clean"),
            export_jobs: queue(&host, &wake, "pdfcraft-export"),
            font_scan: queue(&host, &wake, "pdfcraft-font-scan"),
            print_tasks: print_ui::PrintTasks::new(host.jobs_shared().clone(), wake.clone()),
            host,
            host_date_language: None,
            ui_font_language: None,
            wake,
            intake,
            #[cfg(not(target_arch = "wasm32"))]
            file_panels: None,
            settings: None,
            dialogs: craft::ui::dialog::DialogHost::new(),
            prompts: Default::default(),
            preferences: None,
            shortcuts: None,
            panes: Default::default(),
            dock: std::sync::Arc::new(side_panels::default_workspace(craft::behavior::DockSide::End)),
            dock_specs: Default::default(),
            dock_shown: Default::default(),
            command_states: Default::default(),
            rail_side: craft::behavior::DockSide::End,
            rail_controls_top: false,
            session: Session::new(),
            status_captions_lang: None,
            views: Vec::new(),
            closed_tabs: Vec::new(),
            tab_groups: Vec::new(),
            next_group_id: 1,
            editing_group: None,
            group_title_draft: String::new(),
            rename_draft: None,
            rename_returned: rename_ui::Returned::default(),
            active: None,
            last_frame_active: None,
            typing_refused: false,
            mode: Mode::AllTools,
            default_mode: Mode::AllTools,
            view_defaults: Default::default(),
            show_form_field_reminder: true,
            highlight_fields: true,
            units: Default::default(),
            show_page_boxes: false,
            blank_paper: crate::paper::Paper::system(),
            mode_override: None,
            left: LeftPanel::AllTools,
            last_right: RightPanel::Comments,
            notice_inset: 0.0,
            toolbar_tools_open: true,
            toolbar_margin: None,
            toolbar_restored: true,
            place_toolbar: false,
            default_tools_width: crate::panels::side_panels::TOOLS_WIDTH,
            right_before_read: None,
            comments_panel_closed: false,
            right_panel_closed: false,
            portfolio_initial: None,
            portfolio_seen: None,
            portfolio_panel: None,
            quick_tool: QuickTool::Select,
            text_tool_up: None,
            full_screen_tool: None,
            comment_prefs: Default::default(),
            recent_colours: Default::default(),
            colour_picks: Default::default(),
            hotbar: Default::default(),
            // A fresh install follows the desktop's appearance (#1248); saved settings override.
            theme_preference: craft::theme::ModeChoice::System,
            suite: craft::theme_store::SuiteClient::memory(),
            reading_colors: Default::default(),
            show_page_edge_shadows: true,
            show_rulers: false,
            scroll_speed: scroll_speed::ScrollSpeed::default(),
            invert_middle_drag: false,
            animation_effects: craft::theme::MotionChoice::System,
            full_screen_escape_exits: true,
            full_screen_fill: true,
            language: i18n::AUTO.to_string(),
            ui_scale: None,
            title_bar_choice: Default::default(),
            requires_native_frame: false,
            applied_title_bar: None,
            flatten_fill_sign_on_save: false,
            ask_to_lock_signatures: true,
            placed_signatures: Default::default(),
            pending_lock: None,
            lock_answered: None,
            fill_text_size: fill_sign::TEXT_SIZE,
            fill_tool: fill_sign::FillTool::Signature,
            fill_text_color: [0.0; 3],
            fill_text_border: 0.0,
            fill_text_border_color: None,
            fill_text_border_shape: pdfcraft_engine::BorderShape::Rectangle,
            fill_text_default: fill_sign::TextBorder::NONE,
            #[cfg(not(target_arch = "wasm32"))]
            updater,
            startup_check: false,
            printer_source: None,
            options_source: None,
            default_paper_source: None,
            printer_papers_source: None,
            spooler: None,
            driver_dialog: None,
            two_sided_source: None,
            palette_open: false,
            all_tools_expanded: false,
            all_tools_full: false,
            all_tools_query: String::new(),
            all_tools_tab: (None, false),
            recent: Vec::new(),
            recent_limit: crate::RECENT_FILES_DEFAULT,
            recent_view: craft::ui::shell::RecentView::List,
            recent_sort: craft::ui::shell::RecentSort::Opened,
            reopen_last_session: false,
            restore_last_view: true,
            last_views: Vec::new(),
            last_session: Default::default(),
            session_keeper: Default::default(),
            reload_changed_files: true,
            update_check_at_start: true,
            last_update_prompt_day: None,
            at_exit: None,
            #[cfg(target_os = "windows")]
            save_window_placement: None,
            #[cfg(target_os = "windows")]
            window_frame: None,
            startup_time: None,
            #[cfg(target_os = "macos")]
            metal_fullscreen: MetalFullscreen::default(),
            show_secured_notice: true,
            show_signature_badges: true,
            text_links: true,
            selection_footer_percent: 0,
            always_default_view: false,
            #[cfg(not(target_arch = "wasm32"))]
            watch,
            #[cfg(not(target_arch = "wasm32"))]
            reload_request: None,
            #[cfg(not(target_arch = "wasm32"))]
            pending_opens: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            opening_notice: None,
            #[cfg(not(target_arch = "wasm32"))]
            password_retry: None,
            #[cfg(not(target_arch = "wasm32"))]
            next_open_token: 0,
            #[cfg(not(target_arch = "wasm32"))]
            launch_layout: None,
            #[cfg(not(target_arch = "wasm32"))]
            launch_display_target: None,
            picks: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            save_flow: Default::default(),
            pending_save: None,
            pinned: Default::default(),
            pinned_tools: Vec::new(),
            script_messages: std::collections::VecDeque::new(),
            script_messages_dropped: 0,
            script_failure: None,
            script_failure_shown: None,
            script_shown: None,
            posted_notices: Vec::new(),
            last_edit_refusal: None,
            notices: craft::ui::notices::NoticeCenter::new(),
            progress_requests: Vec::new(),
            progress_cards: Default::default(),
            password_prompt: None,
            unlock_prompt: None,
            screen_mode: Default::default(),
            screen_mode_before_full_screen: Default::default(),
            host_save: None,
            host_dirty: None,
            os_events: None,
            close_guard: None,
            close_guard_dialog: None,
            props_session: None,
            summary_sort: Default::default(),
            summarize_dialog: None,
            sign_draft: None,
            presign: None,
            digital_ids: Vec::new(),
            sig_open: Default::default(),
            a11y_options: a11y_ui::A11yOptions::default(),
            ocr_draft: ocr_ui::OcrDraft::default(),
            ocr_run: None,
            ocr_batch: None,
            #[cfg(target_arch = "wasm32")]
            ocr_web_batch: None,
            #[cfg(target_arch = "wasm32")]
            ocr_web_waiting: None,
            ocr_verify: ocr_verify::OcrVerify::default(),
            panicking_frames: 0,
            frame_panicked: false,
            logic_without_ui: false,
            #[cfg(test)]
            panic_next: None,
            custom_actions: Vec::new(),
            action_run: None,
            pdfa: Default::default(),
            compare_old: None,
            compare_pages: String::new(),
            compare: None,
            js_console: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            script_pending: None,
            js_dialog: None,
            a11y: a11y_ui::A11yState::default(),
            tags_state: Default::default(),
            a11y_skipped: Default::default(),
            os_key_store_ids: false,
            cert_viewer: None,
            space_audit: Default::default(),
            space_audit_of: None,
            space_audit_pending: Default::default(),
            combine_draft: Vec::new(),
            combine_conflicts: Default::default(),
            combine_tab: Default::default(),
            combine_columns: Default::default(),
            combine_view: Default::default(),
            combine_zoom: 1.0,
            organize_zoom: 1.0,
            image_import: None,
            custom_stamps: Vec::new(),
            stamp_dialog: None,
            optimize_run: None,
            reduce_quality: Default::default(),
            reduce_target: None,
            scan_clean_draft: scan_clean_ui::ScanCleanDraft::default(),
            scan_clean_run: None,
            page_clipboard: None,
            comment_clipboard: None,
            object_clipboard: None,
            object_clip_mark: Default::default(),
            last_snapshot: None,
            last_snapshot_of: None,
            last_copied_image: None,
            last_copied_file: None,
            clipboard,
            page_props_draft: None,
            delete_pages_draft: None,
            form_preview: false,
            #[cfg(not(target_arch = "wasm32"))]
            recovery: store,
            recovered,
            autosave,
            recovered_paths: Default::default(),
            attachment_zones: Default::default(),
            native_menu: None,
            window_menu_bar: Default::default(),
            window_title: String::new(),
            page_title: String::new(),
            control: None,
            #[cfg(not(target_arch = "wasm32"))]
            control_server: None,
            control_epoch: 0,
            #[cfg(not(target_arch = "wasm32"))]
            agents: None,
            agent_guard: None,
            #[cfg(not(target_arch = "wasm32"))]
            agent_folders: None,
            agent_input: None,
            bookmark_clipboard: None,
            word_count_options: Default::default(),
            printer_marks_draft: Default::default(),
            convert_colours_draft: Default::default(),
            hairlines_draft: Default::default(),
            text_style_draft: Default::default(),
            boxes_draft: Default::default(),
            marks_draft: Default::default(),
            marks_preview: None,
            attachment_description: None,
            page_scale_doc: None,
            page_scale_shared: None,
            export_draft: Default::default(),
            export_status: None,
            signature: None,
            initials: None,
            sign_graphic: sign_ui::SignGraphic::Name,
            comment_props: None,
            redact_prefs: RedactPrefs::default(),
            redact_defaults: RedactPrefs::default(),
            redact_props: None,
            redact_search: RedactSearchDraft::default(),
            redact_search_open: false,
            hidden_draft: None,
            print_draft: PrintDraft::default(),
            text_style: content_ui::default_style(),
            text_font_page: None,
            edit_more: false,
            replace_source: None,
            #[cfg(not(target_arch = "wasm32"))]
            document_fonts: None,
            pending_urls: Vec::new(),
            startup_superseded: false,
            startup_files: Vec::new(),
            community_card_closed: false,
            embedded: false,
            renderer: None,
            build_commit: None,
            build_date: None,
            build_version: None,
            pending_link: None,
            pending_window: None,
            pending_remote_link: None,
            #[cfg(all(feature = "collab", not(target_arch = "wasm32")))]
            hosted_config: None,
            #[cfg(all(feature = "collab", not(target_arch = "wasm32")))]
            hosted_config_read: false,
            #[cfg(all(feature = "collab", not(target_arch = "wasm32")))]
            hosted_error: None,
            #[cfg(all(feature = "collab", not(target_arch = "wasm32")))]
            hosted_saves: Vec::new(),
            #[cfg(feature = "collab")]
            page_saves: Vec::new(),
            session_saves: Vec::new(),
            #[cfg(feature = "collab")]
            page_client: None,
            #[cfg(feature = "collab")]
            page_cabinet: None,
            #[cfg(feature = "collab")]
            page_room_pending: None,
            #[cfg(feature = "collab")]
            page_relay_pending: None,
        }
    }

    /// Fields are being edited (Prepare a form or its Calculation order is open, or a field tool
    /// is picked), unless the form is being previewed.
    pub fn is_preparing(&self) -> bool {
        ((self.left_open() && matches!(self.left, LeftPanel::Tool("form") | LeftPanel::CalculationOrder))
            || matches!(self.quick_tool, QuickTool::Field(_)))
            && !self.form_preview
    }

    pub fn active_ids(&self) -> Option<(usize, DocId)> {
        self.active.and_then(|i| self.views.get(i).map(|v| (i, v.id)))
    }

    /// The right panel showing, as the dock has it.
    pub(crate) fn right(&self) -> Option<RightPanel> {
        side_panels::right_of(&self.dock)
    }

    /// Whether the dock has the Tools panel open; Read mode and the expanded All tools view hide it without closing it.
    pub fn left_open(&self) -> bool {
        self.dock.layout().contains(&side_panels::PanelId::Tools)
    }

    /// Opens or closes the Tools panel in the dock, the one record of it (L-136).
    pub fn set_left_open(&mut self, open: bool) {
        side_panels::set_panel_visible(self, side_panels::PanelId::Tools, open);
    }

    /// The app's root values for this frame: appearance mode, motion, interface scale and the
    /// interface language's direction. The one place the app's `RootEnv` is built.
    pub(crate) fn root_env(&self, ctx: &egui::Context) -> RootEnv {
        static SIZES: std::sync::OnceLock<Arc<craft::theme::AppSizes>> = std::sync::OnceLock::new();
        let sizes = SIZES.get_or_init(|| {
            let mut sizes = craft::theme::AppSizes::default();
            // PdfCraft's shapes and sizes from before the framework port (v0.22.0's `theme.rs`), over the
            // framework's Comfortable set: buttons with 6-point corners rather than pills, windows with 10-point
            // corners, 13-point button labels, 11-point small text and 8 points between neighbouring controls.
            // They go in the Comfortable section only, so Compact keeps the framework's own tighter set.
            for (path, value) in [
                ("typography.display.size", 24.0),
                ("typography.display.line_height", 29.0),
                ("radius.button", 6.0),
                ("radius.window", 10.0),
                ("typography.label.size", 13.0),
                ("typography.caption.size", 11.0),
                ("space.gap.item", 8.0),
            ] {
                sizes.comfortable.insert(path.into(), craft::theme::SizeValue::Number(value));
            }
            Arc::new(sizes)
        });
        let lang = i18n::Lang::from_pref(&self.language);
        let direction = if lang.rtl() { craft_i18n::Direction::Rtl } else { craft_i18n::Direction::Ltr };
        let system = craft::ui::runtime::env::system_text_scale(ctx).unwrap_or(1.0);
        let native = ctx.native_pixels_per_point().unwrap_or(1.0);
        let mut root = RootEnv::new()
            .mode(self.theme_preference)
            .density(craft::theme::Size::Comfortable)
            .direction(direction)
            .scale(Scale::new(crate::ui_scale::zoom(self.ui_scale, system, native)))
            // Wheel notches scale through the canvas's wheel line; touchpad points through this gain (#1904).
            .wheel_speed(WheelSpeed::new(1.0, self.scroll_speed.touchpad_gain()));
        if let Ok(theme) = craft::theme::ThemeId::parse("craft.graphite") {
            root.set_theme(theme);
        }
        root.sizes = Arc::clone(sizes);
        // Windows caption buttons and the free title band keep the normal arrow while remaining draggable.
        #[cfg(windows)]
        root.values.set(craft::ui::contract::MoveBandCursor::Arrow);
        // Every parameter dialog lays out as a document dialog: inline captions, shaded groups, buttons across the foot.
        root.values.set(craft::ui::patterns::form_dialogs::DialogLayout(craft::ui::patterns::form_dialogs::ParamLayout::Document));
        // PdfCraft's looks, opt-in over the framework's defaults: the filled dropdown triangle, shrinking document
        // tabs with the modified dot, quiet (ghost) Cancel and Don't Save, the theme's page insets and the note
        // pop-up's flat Reply button.
        root.values
            .set(craft::ui::controls::disclosure::DropdownArrow::Triangle)
            .set(craft::ui::tabs::DocumentTabLook::Shrinking)
            .set(craft::ui::sections::DialogButtonLook::Quiet)
            .set(craft::pages::ui::PageInsets::Theme)
            .set(craft::review::ui::thread::NoteReplyLook::Flat);
        root.motion = self.animation_effects;
        // Today is the session's day, the one its date formats and Fill & Sign's Date tool use: the calendars ring it
        // and pick it.
        let (year, month, day) = self.session.today();
        match craft_i18n::CalendarDate::new(year, u8::try_from(month).unwrap_or(0), u8::try_from(day).unwrap_or(0)) {
            Some(today) => root.today(today),
            None => root,
        }
    }

    /// Read mode and full screen hide the hotbar (the quick tools), and its tools window with it.
    pub(crate) fn hotbar_hidden(&self) -> bool {
        self.mode == crate::Mode::Read || self.screen_mode.body_only()
    }

    /// The pages are covered, and no page key reaches them, a menu click's included: by a dialog or
    /// prompt (`modal_open`), by the palette, or by the OCR Verify screen, which takes the pages'
    /// place.
    pub(crate) fn covers_pages(&self) -> bool {
        // Full screen draws the page alone: not the palette, nor the OCR Verify screen it was
        // entered over. Dialogs and prompts show there too.
        let shown = !(self.screen_mode.body_only() && self.active.is_some());
        self.modal_open() || self.prompts.full_screen.is_some() || (self.palette_open || self.ocr_verify.open) && shown
    }

    /// A dialog or prompt is open over the window: the keyboard is its own, and nothing may act
    /// on the document underneath it. The full-screen prompt covers the pages (`covers_pages`)
    /// while leaving the menus on, as production's `pending_full_screen` did.
    pub(crate) fn modal_open(&self) -> bool {
        // Dialogs other than the full-screen prompt (which leaves the menus on) and the startup recovery offer.
        let fs_open = self.prompts.full_screen.is_some_and(|(id, _)| self.dialogs.open_dialogs().iter().any(|d| d.id == id));
        self.dialogs.open_dialogs().len() > usize::from(fs_open) + usize::from(self.dialogs.is_open::<craft::ui::dialog::RecoveryDialog>())
            || self.password_prompt.is_some()
            || self.unlock_prompt.is_some()
            || self.pending_link.is_some()
            || self.pending_remote_link.is_some()
            || self.preferences.is_some()
            || self.shortcuts.is_some()
            || self.redact_props.is_some()
            || self.redact_search_open
            || self.hidden_draft.is_some()
            || self.sign_draft.is_some()
            || self.cert_viewer.is_some()
            || self.js_dialog.is_some()
            || self.comment_props.is_some()
            || self.stamp_dialog.is_some()
    }

    /// Show `msg` as a notice.
    pub fn notify(&mut self, msg: impl Into<String>) {
        self.posted_notices.push(craft::ui::notices::PostedNotice::new(msg));
    }

    /// Notify with a static message in the UI language.
    pub fn notify_tr(&mut self, text: &str) {
        self.notify(tl!(text).to_string());
    }

    /// Notify with an error's own text. Engine and OS messages are not translated: matching their
    /// English wording would break silently whenever it changes.
    pub fn notify_error(&mut self, error: impl std::fmt::Display) {
        self.notify(error.to_string());
    }

    /// Notify with a `{name}`-style template in the UI language (placeholders filled once).
    pub fn notify_fmt(&mut self, template: &str, args: &[(&str, &str)]) {
        self.notify(i18n::fmt(tl!(template), args));
    }

    /// `true` while any open document still waits for page renders (used by headless capture).
    pub fn render_pending(&self) -> bool {
        self.views.iter().any(|v| v.render_pending())
    }

    /// `true` until the installed fonts have been found and catalogued, which the Format text
    /// font field starts when it first shows. The field is shut ("Loading fonts…") while the
    /// catalogue is built, and a list opened before that closes when it arrives, so a headless
    /// test waits for this to be `false` before it opens the field.
    pub fn installed_fonts_pending(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.document_fonts.as_ref().is_none_or(|fonts| !fonts.catalog.is_ready())
        }
        #[cfg(target_arch = "wasm32")]
        {
            false
        }
    }

    /// Check whether a tool group is pinned to Home.
    pub fn is_tool_pinned(&self, id: &str) -> bool {
        self.pinned_tools.iter().any(|t| t == id)
    }

    /// Pin a tool group to Home. Returns true if newly pinned.
    pub fn pin_tool(&mut self, id: &str) -> bool {
        if pdfcraft_engine::catalog::group(id).is_none() {
            return false;
        }
        if !self.is_tool_pinned(id) {
            self.pinned_tools.push(id.to_string());
            if let Some(g) = pdfcraft_engine::catalog::group(id) {
                self.notify_fmt("Pinned {tool} to Home", &[("tool", tl!(g.label))]);
            }
            return true;
        }
        false
    }

    /// Unpin a tool group from Home.
    pub fn unpin_tool(&mut self, id: &str) {
        if let Some(pos) = self.pinned_tools.iter().position(|t| t == id) {
            self.pinned_tools.remove(pos);
            if let Some(g) = pdfcraft_engine::catalog::group(id) {
                self.notify_fmt("Unpinned {tool} from Home", &[("tool", tl!(g.label))]);
            }
        }
    }

    /// Toggle a tool group's pinned state on Home. Returns whether it is now pinned.
    pub fn toggle_pin_tool(&mut self, id: &str) -> bool {
        if self.is_tool_pinned(id) {
            self.unpin_tool(id);
            false
        } else {
            self.pin_tool(id)
        }
    }
}

impl eframe::App for PdfCraftApp {
    /// The runtime's fired commands and this frame's root values, before egui reads the input.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        // The commands the keys and clicks an agent queued fire here, held to its folders.
        let scope = self.agent_scope();
        crate::agent_scope::confine(scope.as_ref(), || self.prepare_raw_input(ctx, raw));
    }

    /// The preferences go to the settings store, which writes them when they changed.
    fn save(&mut self, _storage: &mut dyn eframe::Storage) {
        #[cfg(target_os = "windows")]
        if let Some(save) = &self.save_window_placement {
            save(_storage);
        }
        self.save_settings();
    }

    /// Starts an update that waits for the exit. On macOS the process ends before the app is dropped.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        #[cfg(not(target_arch = "wasm32"))]
        if !crate::settings::is_nightly() {
            self.updater.start_pending_update();
        }
        if let Some(at_exit) = self.at_exit.take() {
            at_exit();
        }
    }

    /// Each frame's work before drawing: the update check, opens, control-channel requests, the
    /// background jobs' results, and last the close path (the "save changes?" questions).
    ///
    /// Last-resort guard (app-agents.md rule 13, #3914): a panic in a frame is reported and the app, with
    /// every open tab, keeps running; see `frame_guard`.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.begin_logic();
        #[cfg(not(target_arch = "wasm32"))]
        self.update_logic(ctx);
        let scope = self.agent_scope();
        crate::agent_scope::confine(scope.as_ref(), || self.guarded_frame(ctx, |app| app.logic_unguarded(ctx)));
        self.run_close_path(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        #[cfg(not(target_arch = "wasm32"))]
        embed::before_ui(ui.ctx(), frame);
        #[cfg(target_os = "macos")]
        self.metal_fullscreen.apply(ui.ctx(), frame);
        #[cfg(target_arch = "wasm32")]
        let _ = frame;
        self.begin_ui();
        // The native file panels the host's file service asked for, over this window.
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(panels) = self.file_panels.as_mut() {
            panels.pump_with(&mut self.dialogs, Some(&*frame));
        }
        let ctx = ui.ctx().clone();
        let scope = self.agent_scope();
        crate::agent_scope::confine(scope.as_ref(), || self.guarded_frame(&ctx, |app| app.ui_unguarded(ui)));
        self.settle_agent_input(&ctx);
        self.end_ui();
        if !self.frame_panicked
            && let Some(start) = self.startup_time.take()
        {
            log::info!(target: "pdfcraft::startup", "+{} ms: first UI pass finished", start.elapsed().as_millis());
        }
    }
}

impl PdfCraftApp {
    fn logic_unguarded(&mut self, ctx: &egui::Context) {
        #[cfg(test)]
        self.injected_panic(crate::frame_guard::FramePart::Logic);
        // Files the operating system asked to open reach the intake before this frame opens it.
        if let Some(poll) = &self.os_events {
            poll();
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.poll_script_dialog(ctx);
        // Notices raised outside `ui` (opened files, the control channel) translate too.
        let lang = i18n::Lang::from_pref(&self.language);
        i18n::set_current(lang);
        self.apply_status_captions(lang);
        // Form date fields name months in the date language (Preferences ▸ Date format), which
        // follows the interface language until one is picked (#5303).
        pdfcraft_engine::dates::use_form_date_language(self.session.date_language().unwrap_or(lang.code()));
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.poll_pending_opens(ctx);
            self.poll_pending_destinations();
        }
        self.check_restored_recent();
        // Showing a document hides the Combine files tab.
        if self.active.is_some() && self.combine_tab.focused {
            self.combine_tab.focused = false;
        }
        // The page shown large, while it shows: leaving the tab, whichever way, closes it.
        if !self.combine_showing() {
            self.close_combine_preview();
        }
        // The picks first: a file the user picked opens ahead of a startup file that arrived with it, which then waits
        // for that open and goes to a background tab.
        self.process_picks(ctx);
        // PLAN: assumed PdfCraftApp::open_intake(&mut self, &egui::Context), which opens what the intake holds (pdf-shell-w13).
        self.open_intake(ctx);
        self.present_portfolios(ctx);
        self.script_tick(ctx);
        self.control_logic(ctx);
        self.room_tick(ctx);
        self.autosave_tick(ctx, web_time::Instant::now());
        // Reload documents whose files a build rewrote (#431).
        #[cfg(not(target_arch = "wasm32"))]
        self.watch_files(ctx);
        if self.host_dirty.is_some() {
            // An OCR review not yet accepted or rejected is work the page would lose, too.
            let dirty = self.work_at_risk();
            if let Some(report) = self.host_dirty.as_mut() {
                report(dirty);
            }
        }
        // The browser asks before a reload or a tab close loses that work.
        #[cfg(target_arch = "wasm32")]
        craft::quit::web::hold_leave(self.work_at_risk());
        self.poll_print();
        // Scrolling and group-drag previews are transient: never resume after changing tabs,
        // opening a modal/palette, or returning to a window that lost focus.
        let blocked = self.modal_open() || self.palette_open || !ctx.input(|i| i.focused);
        for (index, view) in self.views.iter_mut().enumerate() {
            let shut = blocked || self.active != Some(index);
            view.session.objects.set_input_blocked(shut);
            if shut {
                view.left_screen();
            }
            // Edit text and Add text's drags end while their input is blocked rather than wait, to
            // land wherever the pointer is once it opens again.
            if shut && matches!(self.quick_tool, QuickTool::EditText | QuickTool::AddText) {
                view.cancel_pointer_gestures(ctx);
            }
        }
        self.apply_text_of_put_down_tool(ctx);
        self.process_pending_edits(ctx);
        self.poll_export();
        self.auto_ocr_scanned_page(ctx);
        self.poll_ocr(ctx);
        self.poll_optimize();
        self.poll_scan_clean();
        self.poll_action();
        // The OCR Verify screen's runs and re-reads may have finished while no frame was drawn.
        let verify = self.verify_jobs.counts();
        if verify.queued + verify.running + verify.finished > 0 {
            workflows::ocr_verify::with_state(self, workflows::ocr_verify::OcrVerify::poll);
        }
        // A run or re-read asked for while the web build downloaded the models starts when they land.
        #[cfg(target_arch = "wasm32")]
        if self.ocr_verify.awaiting_models.is_some() {
            workflows::ocr_verify::with_state(self, workflows::ocr_verify::OcrVerify::poll_models);
        }
        self.reopen_returned_rename(ctx);
        self.settle_presign(ctx);
        self.sync_titles(ctx);
    }

    /// Drive each shared document's live room: announce the page the reader turned to, read the
    /// room on the pump's cadence, and hand it to the presence pane. A single-user document has
    /// no pump and this does nothing, so its frames are unchanged.
    fn room_tick(&mut self, ctx: &egui::Context) {
        // The desktop's own room (increment 1.24), when the `collab` feature opened one.
        #[cfg(all(feature = "collab", not(target_arch = "wasm32")))]
        let hosting = self.hosted_room_tick(ctx);
        // The page's own room (increment 1.29), when the web shell attached one.
        #[cfg(feature = "collab")]
        let room_attaching = self.page_room_attach_tick();
        #[cfg(feature = "collab")]
        let paging = self.page_room_tick(ctx) || room_attaching;
        // The page's client of a room somebody else hosts (increment 1.32): ticked until its join
        // answer lets it attach to a document, then the per-view loop below serves it.
        #[cfg(feature = "collab")]
        let clienting = self.page_client_tick(ctx);
        // The cabinet a page shell opened from `?cabinet=`, until its document is open.
        #[cfg(feature = "collab")]
        let cabinet = self.page_cabinet_tick();
        let elapsed = ctx.input(|input| std::time::Duration::from_secs_f32(input.stable_dt));
        let mut shared = false;
        let mut publishing = false;
        let mut replica_due = Vec::new();
        for (index, view) in self.views.iter_mut().enumerate() {
            let page = view.view.current;
            if view.session_save.as_ref().is_some_and(|save| save.pending()) {
                // A base the cabinet did not take waits for the next probe: keep frames coming.
                publishing = true;
            }
            if view.has_room() {
                // The in-process relay has no push channel and a hosted room queues what peers
                // submitted: probe on a cadence slower than presence, so the window shows other
                // participants' edits.
                shared = true;
                view.replica_ticks = view.replica_ticks.saturating_add(1);
                if view.replica_ticks >= 8 {
                    view.replica_ticks = 0;
                    replica_due.push(index);
                }
            }
            let Some(pump) = view.room.as_mut() else { continue };
            shared = true;
            let step = pump.tick(elapsed, page);
            if let Some(result) = step.room {
                match result {
                    Ok(room) => view.presence.sync_room(&room),
                    Err(error) => view.presence.sync_failed(error.to_string()),
                }
            }
        }
        for index in replica_due {
            self.poll_room_edits_at(ctx, index);
        }
        // A hosted session's Save retries a base the cabinet did not take (a retryable failure),
        // on a cadence slower than the room's.
        let sessions: Vec<usize> = self.views.iter().enumerate().filter(|(_, view)| view.session_save.is_some()).map(|(index, _)| index).collect();
        for index in sessions {
            self.retry_session_save(ctx, index);
        }
        if shared || publishing {
            // The pump polls rather than waits for a push: keep the cadence alive while a shared
            // document or a waiting publication is open. A single-user app still sleeps between frames.
            ctx.request_repaint_after(pdfcraft_collab_adapter::ROOM_INTERVAL);
        }
        #[cfg(feature = "collab")]
        if cabinet {
            // A cabinet waiting for its document attaches on the next frame.
            ctx.request_repaint_after(pdfcraft_collab_adapter::ROOM_INTERVAL);
        }
        #[cfg(all(feature = "collab", not(target_arch = "wasm32")))]
        if hosting {
            // The hosted room serves a socket it cannot be woken by: frames keep arriving while it
            // is open, exactly as for the presence pump.
            ctx.request_repaint_after(pdfcraft_collab_adapter::ROOM_INTERVAL);
        }
        #[cfg(feature = "collab")]
        if paging || clienting {
            // The page's room is an inline loop and its client reads a socket: both only serve
            // when ticked, so the frame cadence keeps a peer's message from waiting for a redraw.
            ctx.request_repaint_after(pdfcraft_collab_adapter::ROOM_INTERVAL);
        }
    }

    /// Attach the page's client of a room somebody else hosts (increment 1.32). The shell hands
    /// it over once, from `?room=`; `room_tick` ticks it until its join answer names the committed
    /// base and then attaches it to the document the window shows.
    #[cfg(feature = "collab")]
    pub fn attach_page_client(&mut self, room: pdfcraft_collab_adapter::ClientRoom) {
        self.page_client = Some(room);
    }

    /// Attach the page shell's cabinet (increment 1.34). The shell hands it over once, from
    /// `?cabinet=`; the window attaches it to the active document the first frame that document is
    /// open, and File › Save becomes the cabinet's commit through the browser's `fetch`.
    #[cfg(feature = "collab")]
    pub fn attach_page_cabinet(&mut self, cabinet: Box<dyn pdfcraft_collab_adapter::Cabinet>, file: Option<String>, copy: Option<(u64, String)>) {
        self.page_cabinet = Some(crate::PageCabinet { cabinet, file, copy });
    }

    /// Attach the page's own room a web shell rebuilt from its browser store (increment 1.35). The
    /// shell has already opened the room's document; the room joins the view holding it on the
    /// next tick, and a page without one is the single-user editor it always was.
    #[cfg(feature = "collab")]
    pub fn attach_page_room(&mut self, room: pdfcraft_collab_adapter::PageReplica<Box<dyn pdfcraft_collab_adapter::Cabinet>>) {
        self.page_room_pending = Some(room);
    }

    /// Attach the owner's journal a reader tab's poll fills (increment 1.37). The shell hands it
    /// over with the page room; `page_room_attach_tick` moves both onto the document, and
    /// `page_room_tick` applies each queued change through the room's follow.
    #[cfg(feature = "collab")]
    pub fn attach_page_relay(&mut self, relay: pdfcraft_collab_adapter::RelayFeed) {
        self.page_relay_pending = Some(relay);
    }

    /// Move a page room the shell handed over onto the document it opened. Returns whether a room
    /// is still waiting for a document (a frame keeps coming while the open is in flight).
    #[cfg(feature = "collab")]
    fn page_room_attach_tick(&mut self) -> bool {
        if self.page_room_pending.is_none() {
            return false;
        }
        if self.views.is_empty() {
            // The shell opens the room's document before it hands the room over; nothing on screen
            // means there is no view to join, and the room is not worth a frame each repaint.
            self.page_room_pending = None;
            self.page_relay_pending = None;
            return false;
        }
        let index = self.active_ids().map(|(index, _)| index).unwrap_or(0);
        let Some(room) = self.page_room_pending.take() else { return false };
        let relay = self.page_relay_pending.take();
        if let Some(view) = self.views.get_mut(index) {
            view.attach_page_room(room);
            // A reader tab's feed joins the same document (increment 1.37); the writer has none.
            if let Some(relay) = relay {
                view.attach_page_relay(relay);
            }
        }
        false
    }

    /// One pass of the shell's cabinet: attach it to the active document once it is open. A
    /// document that already has a room (or a cabinet) keeps its own commit path and the shell's
    /// cabinet is dropped, so a page with `?room=` is the room's client, not a second writer.
    /// Returns whether a cabinet is still waiting for a document to attach to.
    #[cfg(feature = "collab")]
    fn page_cabinet_tick(&mut self) -> bool {
        if self.page_cabinet.is_none() {
            return false;
        }
        let Some((index, id)) = self.active_ids() else { return true };
        let occupied = self.views.get(index).is_some_and(|view| view.has_room() || view.session_save.is_some());
        if occupied {
            self.page_cabinet = None;
            return false;
        }
        let Some(pending) = self.page_cabinet.take() else { return false };
        let name = self.session.get(id).map(|document| document.name.clone()).unwrap_or_default();
        let file = pending.file.unwrap_or(name);
        if let Some(view) = self.views.get_mut(index) {
            match pending.copy {
                Some((version, etag)) => view.attach_cabinet_from_copy(pending.cabinet, file, version, etag),
                None => view.attach_cabinet(pending.cabinet, file),
            }
        }
        false
    }

    /// Tick the page's client before it belongs to a document. Its join answer names the room's
    /// committed base: the window attaches to a document already holding those bytes, or opens
    /// them as the room's copy. Returns whether a client is in play, so the caller keeps the
    /// frame cadence alive.
    #[cfg(feature = "collab")]
    fn page_client_tick(&mut self, ctx: &egui::Context) -> bool {
        let (failure, refusals, joined) = {
            let Some(room) = self.page_client.as_mut() else { return false };
            let failure = room.tick().err().map(|error| error.to_string());
            let refusals = room.take_refusals();
            let joined = room.joined();
            (failure, refusals, joined)
        };
        if let Some(error) = failure {
            self.notify_error(error);
        }
        for reason in refusals {
            self.notify_error(&reason);
        }
        if !joined {
            return true;
        }
        let Some(room) = self.page_client.take() else { return true };
        self.attach_joined_client(ctx, room);
        true
    }

    /// The room answered the join: show its document. A document already holding the committed
    /// base is the room's copy and keeps its tab (nothing reloads); otherwise the base opens as a
    /// new document named for the room. The join's tail and every ruled change after it become the
    /// edits the window applies.
    #[cfg(feature = "collab")]
    fn attach_joined_client(&mut self, ctx: &egui::Context, mut room: pdfcraft_collab_adapter::ClientRoom) {
        let Some(base) = room.take_join_base() else { return };
        let matching = self.views.iter().position(|view| {
            self.session.get(view.id).is_some_and(|doc| {
                let saved = doc.saved_bytes();
                saved.len() == base.len() && saved.as_slice() == base.as_slice()
            })
        });
        let index = match matching {
            Some(index) => index,
            None => {
                let name = room.name().to_owned();
                if let Err(error) = self.open_bytes(ctx, &name, None, base) {
                    self.notify_fmt("Couldn't open the room's document {name}: {e}", &[("name", &name), ("e", &error)]);
                    self.page_client = Some(room);
                    return;
                }
                match self.active {
                    Some(index) => index,
                    None => {
                        self.page_client = Some(room);
                        return;
                    }
                }
            }
        };
        let edits = room.take_edits();
        if let Some(view) = self.views.get_mut(index) {
            view.attach_client(room);
        }
        for edit in edits {
            self.apply_remote_edit(ctx, index, edit);
        }
        if let Some(view) = self.views.get_mut(index)
            && let Some(client) = view.client.as_ref()
        {
            view.presence.set_client_link(client.link());
            view.presence.set_role(crate::presence::role_of(client.role()));
        }
    }

    /// Apply one reader tab's journal feed to its page room (increment 1.43): a rebased compacted
    /// store first — the latest snapshot plus tail becomes the room's new base and its bytes come
    /// back for the caller to replace the document in place — then the changes queued after it.
    #[cfg(feature = "collab")]
    fn apply_page_relay(
        relay: &pdfcraft_collab_adapter::RelayFeed,
        room: &mut pdfcraft_collab_adapter::PageReplica<Box<dyn pdfcraft_collab_adapter::Cabinet>>,
        index: usize,
        followed: &mut Vec<(usize, pdfcraft_engine::Edit)>,
    ) -> Result<Option<Vec<u8>>, String> {
        let rebased = match relay.take_base() {
            Some(store) => Some(room.rebase_from(store).map_err(|error| error.to_string())?),
            None => None,
        };
        for change in relay.drain() {
            match room.follow(&change) {
                Ok(Some(edit)) => followed.push((index, edit)),
                Ok(None) => {}
                Err(error) => return Err(error.to_string()),
            }
        }
        Ok(rebased)
    }

    /// Replace each reader tab's document with the base its rebased room opened, keeping the tab,
    /// the page room and the journal feed attached to it (increment 1.43).
    #[cfg(feature = "collab")]
    fn apply_rebased_documents(&mut self, ctx: &egui::Context, rebased: Vec<(usize, Vec<u8>)>) {
        for (index, bytes) in rebased {
            let Some(view) = self.views.get_mut(index) else { continue };
            let page = view.page.take();
            let relay = view.relay.take();
            let opened = self.replace_document(ctx, index, std::sync::Arc::new(bytes));
            if let Some(view) = self.views.get_mut(index) {
                view.page = page;
                view.relay = relay;
                if !opened {
                    view.presence.sync_failed("the room's new base could not be opened".to_owned());
                }
            }
        }
    }

    /// Tick each page room this window serves (increment 1.29): the inline loop on the page's own
    /// clock, then the answers it produced. A participant's change becomes the window edit that
    /// shows it (the replica's `catch_up` reads it on the app's existing cadence), the cabinet's
    /// refusal feeds `save_conflict`, and a Save's receipt finishes on a later frame. Returns
    /// whether a page room is served, so the caller keeps the frame cadence alive.
    #[cfg(feature = "collab")]
    fn page_room_tick(&mut self, ctx: &egui::Context) -> bool {
        // The page's milliseconds: `input.time` is the app's monotonic clock, in seconds.
        let now_ms = (ctx.input(|input| input.time) * 1_000.0).max(0.0) as u64;
        let mut served = false;
        let mut answers = Vec::new();
        let mut published = Vec::new();
        let mut refusals = Vec::new();
        let mut edits = Vec::new();
        // A reader tab's follow of the owner's journal (increment 1.37): the window edits that
        // show each new change, applied after the loop that borrows the views.
        let mut followed = Vec::new();
        // A reader tab that fell behind a compaction (increment 1.43): the new base bytes its
        // rebased room opened, replacing the document in place after the loop.
        let mut rebased: Vec<(usize, Vec<u8>)> = Vec::new();
        // This reader's caret per open document (increment 1.33): the head of the text selection in
        // the page's view space, computed before the loop because it reads the document's info.
        let carets: Vec<Option<pdfcraft_collab_adapter::PageCaret>> = self
            .views
            .iter()
            .map(|view| {
                // Only a page client publishes a caret, and only a reader with a selection has one.
                view.client_room()?;
                view.session.text.selection.as_ref()?;
                let sizes: Vec<(f32, f32)> =
                    self.session.get(view.id).map(|doc| doc.info.pages.iter().map(|page| (page.width, page.height)).collect()).unwrap_or_default();
                view.session.caret_of_text(view.view.rotation, &sizes)
            })
            .collect();
        for (index, view) in self.views.iter_mut().enumerate() {
            let mut failure = None;
            let mut conflict = None;
            let mut link = None;
            let mut role = None;
            if let Some(room) = view.page.as_mut() {
                served = true;
                if let Err(error) = room.tick(now_ms) {
                    failure = Some(error.to_string());
                }
                // The owner's journal, as this reader tab's poll collected it: each change is
                // applied to this copy and becomes the window edit that shows it. A reader never
                // submits it, so the owner's order is not re-sent and the store is not written.
                if let Some(relay) = view.relay.as_ref() {
                    match Self::apply_page_relay(relay, room, index, &mut followed) {
                        Ok(Some(bytes)) => rebased.push((index, bytes)),
                        Ok(None) => {}
                        Err(error) => failure = Some(error),
                    }
                }
                // The cabinet's last refusal is the same conflict surface a hosted Save shows.
                conflict = Some(room.conflict().map(str::to_owned));
                for (answer, base) in room.take_commits() {
                    answers.push((index, answer, base));
                }
                if let Some(answer) = room.take_published() {
                    // The room ran this publication by itself; a Save that queued the commit is
                    // finished from it (increment 1.41), so the base travels with the answer.
                    let base = matches!(answer, pdfcraft_collab_adapter::SaveAnswer::Committed(_))
                        .then(|| pdfcraft_collab_adapter::Replica::base(room).ok())
                        .flatten();
                    published.push((index, answer, base));
                }
                refusals.extend(room.take_refusals());
            }
            if let Some(client) = view.client.as_mut() {
                // A closed link is final: its reason is already in the row, and ticking it would
                // keep the frame cadence awake for a socket that carries nothing more.
                if !matches!(client.link(), pdfcraft_collab_adapter::ClientLink::Down { .. }) {
                    served = true;
                }
                if let Err(error) = client.tick() {
                    failure = Some(error.to_string());
                }
                conflict = Some(client.conflict().map(str::to_owned));
                link = Some(client.link().clone());
                role = Some(client.role());
                for (answer, base) in client.take_saves() {
                    answers.push((index, answer, base));
                }
                for edit in client.take_edits() {
                    edits.push((index, edit));
                }
                refusals.extend(client.take_refusals());
                // The room's other participants: their page, selection and caret. The local
                // caret goes out only when it changed, and never for a viewer.
                if client.may_write() {
                    let _ = client.publish_caret(carets.get(index).and_then(Option::as_ref));
                }
                view.presence.set_peers(crate::presence::peers_of(&client.room()));
            }
            if let Some(error) = failure {
                view.presence.sync_failed(error);
            }
            if let Some(conflict) = conflict {
                view.save_conflict = conflict;
            }
            if let Some(link) = link {
                view.presence.set_client_link(&link);
                if let Some(role) = role {
                    view.presence.set_role(crate::presence::role_of(role));
                }
            }
        }
        for (index, edit) in edits {
            self.apply_remote_edit(ctx, index, edit);
        }
        // A reader that caught up past a compaction replaces its document with the new base and
        // keeps the room and its journal feed attached to the same tab (increment 1.43).
        self.apply_rebased_documents(ctx, rebased);
        for (index, edit) in followed {
            self.apply_remote_edit(ctx, index, edit);
        }
        for (index, answer, base) in answers {
            self.finish_page_save(ctx, index, answer, base);
        }
        // A base the room published without being asked is a success worth telling; a refusal is
        // already the conflict surface above and repeating it every retry would be noise. When a
        // Save is waiting on that view the publication *is* its answer: a page's cabinet (`fetch`)
        // cannot answer inside the click, so the receipt for the queued commit arrives on the
        // retry as a publication, not as a second commit receipt — finishing the Save from it is
        // what clears the document (increment 1.41).
        for (index, answer, base) in published {
            if matches!(&answer, pdfcraft_collab_adapter::SaveAnswer::Committed(_)) && self.page_saves.iter().any(|save| save.view == index) {
                self.finish_page_save(ctx, index, answer, base);
            } else if let pdfcraft_collab_adapter::SaveAnswer::Committed(committed) = answer {
                self.notify(format!("Published the room as version {}", committed.version));
            }
        }
        for reason in refusals {
            self.notify_error(&reason);
        }
        served
    }

    /// Record a hosted-room startup failure and show it: a room that cannot open leaves the
    /// window a single-user editor, and the person must be told why peers cannot connect.
    #[cfg(all(feature = "collab", not(target_arch = "wasm32")))]
    fn hosted_failed(&mut self, error: impl std::fmt::Display) {
        let error = error.to_string();
        self.notify_tr("Collaboration did not start");
        self.notify_error(&error);
        self.hosted_error = Some(error);
    }

    /// The desktop room the environment named (increment 1.24): read once, opened for the active
    /// document once, then served once a frame. The room starts from the document's own bytes; a
    /// room directory that already has a committed base reopens that state instead. A failure is
    /// recorded rather than retried every frame — the next session reopens with the same
    /// environment, and a failed bind or a refused document wants the same look.
    ///
    /// Returns whether a room is being served, so the caller keeps the frame cadence alive.
    #[cfg(all(feature = "collab", not(target_arch = "wasm32")))]
    fn hosted_room_tick(&mut self, ctx: &egui::Context) -> bool {
        if !self.hosted_config_read {
            self.hosted_config_read = true;
            match pdfcraft_collab_adapter::HostConfig::from_env() {
                Ok(config) => self.hosted_config = config,
                Err(error) => self.hosted_failed(error),
            }
        }
        let active = self.active.and_then(|index| self.views.get(index).map(|view| (index, view.id)));
        if let (Some(config), Some((index, id))) = (self.hosted_config.clone(), active) {
            let hosting = self.views.iter().any(|view| view.hosted_room().is_some());
            if !hosting && self.hosted_error.is_none() {
                match self.session.save_full_bytes(id) {
                    Ok(bytes) => match pdfcraft_collab_adapter::HostedRoom::open(&config, bytes.as_ref().clone()) {
                        Ok(room) => match pdfcraft_collab_adapter::HostedReplica::new(room) {
                            Ok(replica) => self.views[index].attach_hosted_room(replica),
                            Err(error) => self.hosted_failed(error),
                        },
                        Err(error) => self.hosted_failed(error),
                    },
                    Err(error) => self.hosted_failed(error),
                }
            }
        }
        let mut served = false;
        let mut answers = Vec::new();
        let mut published = Vec::new();
        let mut refusals = Vec::new();
        for (index, view) in self.views.iter_mut().enumerate() {
            let Some(room) = view.hosted.as_mut() else { continue };
            served = true;
            if let Err(error) = room.pump() {
                view.presence.sync_failed(error.to_string());
            }
            // The cabinet's last refusal is the same conflict surface a hosted Save shows.
            view.save_conflict = room.conflict().map(str::to_owned);
            // The room's worker answers a queued Save and reports what it published on its own.
            for (answer, base) in room.take_commits() {
                answers.push((index, answer, base));
            }
            if let Some(answer) = room.take_published() {
                published.push(answer);
            }
            refusals.extend(room.take_refusals());
        }
        // A Save that finished on the worker runs its continuation here, on the window's frame.
        for (index, answer, base) in answers {
            self.finish_hosted_save(ctx, index, answer, base);
        }
        // A base the room published without being asked (a forced commit or its retry) is a
        // success worth telling; a refusal is already the conflict surface above and repeating it
        // every retry would be noise.
        for answer in published {
            if let pdfcraft_collab_adapter::SaveAnswer::Committed(committed) = answer {
                self.notify(format!("Published the room as version {}", committed.version));
            }
        }
        for reason in refusals {
            self.notify_error(&reason);
        }
        if served {
            ctx.request_repaint_after(pdfcraft_collab_adapter::ROOM_INTERVAL);
        }
        served
    }

    fn ui_unguarded(&mut self, ui: &mut egui::Ui) {
        #[cfg(test)]
        self.injected_panic(crate::frame_guard::FramePart::Ui);
        let ctx = ui.ctx().clone();
        // The preference can change the translation language immediately. Track font installation
        // separately so that the next frame also uses the new language's font order.
        let lang = i18n::Lang::from_pref(&self.language);
        i18n::set_current(lang);
        if self.ui_font_language != Some(lang.code()) {
            crate::fonts::ui_fonts(lang).install(&ctx);
            self.ui_font_language = Some(lang.code());
        }
        // Another tool lets go of a click whose picture is still being found.
        if self.quick_tool != QuickTool::Select {
            for view in &mut self.views {
                view.session.pending_pick = None;
            }
        }
        // Forms' scripts read Highlight fields as `app.runtimeHighlight`.
        let highlight = self.active.and_then(|i| self.views.get(i)).map_or(self.highlight_fields, |v| v.session.highlight_fields);
        self.session.set_field_highlight(highlight);
        panes::frame(self, &ctx);
        self.sync_titles(&ctx);
        // The accessible window takes the same name, so a screen reader (AT-SPI on Linux, UIA on
        // Windows) can tell it apart (#4614). egui builds the root node afresh every pass.
        ctx.accesskit_node_builder(egui::accesskit_root_id(), |root| root.set_label(self.window_title.as_str()));
        // PLAN: assumed chrome::shell(&mut PdfCraftApp, &mut egui::Ui), the AppShell pass: menu bar, tab strip, mode bar, window edges and captions (pdf-chrome-w10).
        // The shell's body is the dock, whose document panel draws the page area or what takes its place
        // (`side_panels::document_view`).
        chrome::shell(self, ui);
        // The keys the app reads itself, once the shell's pass has fired the commands and the tool host has taken
        // its tools' keys; leaving full screen is followed in this same pass.
        self.shortcuts(&ctx);
        self.follow_screen_mode();
        if !self.full_screen_document() && !self.ocr_verify.open {
            // FitWindow and CenterWindow, once the document just opened is laid out.
            self.window_preferences_frame(&ctx);
            self.process_pending_edits(&ctx);
        }
        // Dialogs and notices show in full screen too: a refused field value or a failed save must be seen.
        dialogs::show(self, ui);
        crate::notices::show(self, ui);
        // A notice or progress change made after the notices' turn (a finished job's result) is posted next pass: ask for it.
        if !self.posted_notices.is_empty() || !self.progress_requests.is_empty() {
            ctx.request_repaint();
        }
        for view in &mut self.views {
            crate::canvas::organize::finish_reveal(view, &ctx);
        }
        // A whole-document text copy read off the UI thread reaches the clipboard once its pages are read (after this
        // pass's own copies, which replace it).
        self.drain_text_copies(&ctx);
        // The native menu bar (macOS): its clicks fire as commands and it takes this pass's command states, last.
        crate::menus::frame(self, &ctx);
        // Screenshots are issued only after a settled pass that really drew the window.
        self.control_ui_pass(&ctx);
        // Addresses `open_url` queued: the runtime opens them in the browser.
        for url in self.pending_urls.drain(..) {
            ctx.open_url(egui::OpenUrl::new_tab(url));
        }
    }

    /// Whether the window shows the active document alone on black, as Acrobat's Full Screen Mode (Esc or ⌘L to
    /// leave).
    pub(crate) fn full_screen_document(&self) -> bool {
        self.screen_mode.body_only() && self.active.is_some()
    }

    /// Puts away the views the front tab no longer shows, before the document panel draws.
    pub(crate) fn settle_document_view(&mut self) {
        // Another mode or the Home tab puts the OCR Verify screen away, as Exit does; Correct recognized text brings
        // it back with its review as it was.
        if self.ocr_verify.open && (self.active.is_none() || self.ocr_verify.shown_in.is_some_and(|m| m != self.mode)) {
            self.ocr_verify.open = false;
        }
        self.ocr_verify.shown_in = self.ocr_verify.open.then_some(self.mode);
        // Whichever way another tab came to the front, it shows instead of the expanded view.
        if self.all_tools_full && self.all_tools_tab != self.shown_tab() {
            self.all_tools_full = false;
        }
    }
}
