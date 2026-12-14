//! The application shell: the open documents, the chrome around the page view, and the frame
//! that ties them together.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use cpui::{App, Appearance, Frame, Options, Rect, Ui, Waker, Window};
use rpdf_engine::{DocId, Document, Session};
use rpdf_render::PageInfo;

use crate::canvas::{CANVAS_TAG, Canvas, CanvasState, Tool};
use crate::chrome;
use crate::commands;
use crate::dialogs::{self, Dialog, PromptThen};
use crate::files;
use crate::keys;
use crate::open::{self, OpenJob, Opened};
use crate::panels::{self, Panel};
use crate::render_cache::{Purpose, RasterKey};
use crate::settings::Settings;
use crate::tab::Tab;
use crate::text::{fill, found, tr};
use crate::view::{Layout, ZOOM_STEP, ZoomMode};
use crate::{annotate, exchange, export, forms, marks, organize, protect, rail, structure};

/// A file that is encrypted and waiting for its password.
pub struct PasswordAsk {
    pub name: String,
    pub path: Option<String>,
    pub bytes: Arc<Vec<u8>>,
    /// Whether the last password tried was wrong.
    pub wrong: bool,
}

/// The application: every open document, the chrome, and what the user has asked for.
pub struct Shell {
    pub(crate) session: Session,
    pub(crate) tabs: Vec<Tab>,
    /// The tab the view shows.
    pub(crate) active: Option<usize>,
    pub(crate) canvas: CanvasState,
    pub(crate) panel: Option<Panel>,
    pub(crate) panel_width: f32,
    pub(crate) tools_pane: bool,
    /// The tool category the pane shows, `None` for all of them.
    pub(crate) tool_tab: Option<usize>,
    /// The group of tools the pane has open, if any.
    pub(crate) tool_group: Option<&'static str>,
    /// What the box above the pane finds tools by.
    pub(crate) tool_filter: String,
    /// The document whose notice the person closed.
    pub(crate) notice_dismissed: Option<DocId>,
    /// Read mode: the menus, toolbars and panels are hidden.
    pub(crate) chrome_hidden: bool,
    /// Whether the window fills the screen.
    pub(crate) fullscreen: bool,
    pub(crate) settings: Settings,
    /// Files being opened in the background.
    pub(crate) jobs: Vec<OpenJob>,
    /// The encrypted file waiting for a password.
    pub(crate) password: Option<PasswordAsk>,
    pub(crate) password_text: String,
    pub(crate) dialog: Dialog,
    /// What each tool module remembers between frames: its dialogs and their options.
    pub(crate) organize: organize::State,
    pub(crate) forms: forms::State,
    pub(crate) marks: marks::State,
    pub(crate) protect: protect::State,
    pub(crate) export: export::State,
    pub(crate) structure: structure::State,
    pub(crate) exchange: exchange::State,
    pub(crate) status: String,
    pub(crate) toast: Option<String>,
    /// Commands the interface asked for this frame; they run once the layout is built.
    pub(crate) pending: Vec<&'static str>,
    waker: Option<Waker>,
    appearance: Appearance,
    applied: Option<Appearance>,
    settings_dirty: bool,
}

impl Default for Shell {
    fn default() -> Shell {
        Shell::new()
    }
}

impl Shell {
    pub fn new() -> Shell {
        let settings = Settings::load();
        Shell {
            session: Session::new(),
            tabs: Vec::new(),
            active: None,
            canvas: CanvasState::default(),
            panel: settings.panel.as_deref().and_then(Panel::from_name),
            panel_width: settings.panel_width,
            tools_pane: settings.tools_pane,
            tool_tab: None,
            tool_group: None,
            tool_filter: String::new(),
            notice_dismissed: None,
            chrome_hidden: false,
            fullscreen: false,
            settings,
            jobs: Vec::new(),
            password: None,
            password_text: String::new(),
            dialog: Dialog::None,
            organize: organize::State::default(),
            forms: forms::State::default(),
            marks: marks::State::default(),
            protect: protect::State::default(),
            export: export::State::default(),
            structure: structure::State::default(),
            exchange: exchange::State::default(),
            status: String::new(),
            toast: None,
            pending: Vec::new(),
            waker: None,
            appearance: Appearance::System,
            applied: None,
            settings_dirty: false,
        }
    }

    /// The document the view shows.
    pub fn active_id(&self) -> Option<DocId> {
        self.active.and_then(|index| self.tabs.get(index)).map(|tab| tab.id)
    }

    pub fn active_tab(&mut self) -> Option<&mut Tab> {
        self.active.and_then(|index| self.tabs.get_mut(index))
    }

    pub fn active_doc(&self) -> Option<&Document> {
        self.session.get(self.active_id()?)
    }

    /// Whether every page the view shows has its picture: what a headless capture waits for.
    pub fn page_drawn(&self) -> bool {
        let Some(index) = self.active else { return false };
        let Some(tab) = self.tabs.get(index) else { return false };
        let Some(doc) = self.session.get(tab.id) else { return false };
        let view = &tab.view;
        let layout = view.layout(&doc.info.pages);
        let scale = view.zoom * self.canvas.scale_factor;
        let shown = layout.within(view.scroll_y, view.scroll_y + view.viewport.1);
        !shown.is_empty() && shown.iter().all(|&page| tab.cache.raster(&RasterKey::new(page, scale, view.turns, Purpose::Page)).is_some())
    }

    /// The page view's rectangle in window coordinates, from the last frame.
    pub fn page_rect(&self) -> Rect {
        self.canvas.rect
    }

    /// Looks for text in the active document and shows the Search panel.
    pub fn find(&mut self, query: &str) {
        self.show_panel(Panel::Search);
        if let Some(tab) = self.active_tab() {
            tab.find.set_query(query);
        }
    }

    /// Opens a group of tools in the tools pane, which the panel shows with its commands.
    pub fn open_tool_group(&mut self, id: &'static str) {
        self.tools_pane = true;
        self.tool_group = Some(id);
    }

    /// Sets the theme: "system", "light" or "dark".
    pub fn set_appearance(&mut self, appearance: &str) {
        self.settings.appearance = appearance.to_string();
        self.settings_changed();
    }

    /// Sets how the pages are laid out, and remembers it.
    pub fn set_layout(&mut self, layout: Layout) {
        if let Some(tab) = self.active_tab() {
            tab.view.layout = layout;
        }
        self.settings.continuous = layout != Layout::Single;
        self.settings_changed();
    }

    /// The last thing said in the status bar.
    pub fn status(&self) -> &str {
        &self.status
    }

    /// Runs something against the page view of the active document.
    pub fn with_canvas<R>(&mut self, f: impl FnOnce(&mut Canvas<'_>, &[PageInfo]) -> R) -> Option<R> {
        let index = self.active?;
        let session = &self.session;
        let tab = self.tabs.get_mut(index)?;
        let pages = &session.get(tab.id)?.info.pages;
        let mut canvas = Canvas { session, tab, state: &mut self.canvas };
        Some(f(&mut canvas, pages))
    }

    /// Says something in the status bar, and as a toast.
    pub fn say(&mut self, text: impl Into<String>) {
        let text = text.into();
        self.status = text.clone();
        self.toast = Some(text);
    }

    /// Queues a command; it runs once this frame's layout is built.
    pub fn ask(&mut self, id: &'static str) {
        self.pending.push(id);
    }

    /// Asks for a line of text; `then` says what the answer is for.
    pub fn prompt(&mut self, title: &str, label: &str, text: &str, then: PromptThen) {
        self.dialog = Dialog::Prompt { title: title.to_string(), label: label.to_string(), text: text.to_string(), then };
    }

    /// Called after the active document was changed: what the view was doing is dropped, and
    /// the pages are asked for again.
    pub(crate) fn after_edit(&mut self) {
        self.canvas.drag = None;
        self.canvas.ink.clear();
        self.sync_tabs();
    }

    pub(crate) fn settings_changed(&mut self) {
        self.settings_dirty = true;
    }

    // ---- opening and closing -------------------------------------------------------------

    /// The waker worker threads use to ask for a frame.
    pub(crate) fn waker(&self) -> Waker {
        self.waker.clone().unwrap_or_else(|| Waker::new(|| {}))
    }

    /// Opens a file in the background.
    pub fn open_path(&mut self, path: PathBuf) {
        let job = open::start_file(self.session.open_context(), self.waker(), path);
        self.status = fill("Opening {}…", &[&job.name]);
        self.jobs.push(job);
    }

    /// Opens bytes that are already in memory (a new document, a combine or extract result).
    pub fn open_bytes(&mut self, name: String, bytes: Arc<Vec<u8>>) {
        let job = open::start_bytes(self.session.open_context(), self.waker(), name, None, bytes, None);
        self.jobs.push(job);
    }

    /// Tries an encrypted file again with a password.
    pub fn open_with_password(&mut self, ask: PasswordAsk, password: String) {
        let job = open::start_bytes(self.session.open_context(), self.waker(), ask.name, ask.path, ask.bytes, Some(password));
        self.jobs.push(job);
    }

    /// Collects what the background jobs have finished.
    fn poll_jobs(&mut self) {
        let mut finished = Vec::new();
        for (index, job) in self.jobs.iter().enumerate() {
            if let Ok(opened) = job.result.try_recv() {
                finished.push((index, opened));
            }
        }
        for (index, opened) in finished.into_iter().rev() {
            let job = self.jobs.remove(index);
            match opened {
                Opened::Ready(prepared) => {
                    let id = self.session.commit_open(*prepared);
                    self.add_tab(id, job.path);
                }
                Opened::NeedsPassword { name, path, bytes } => {
                    self.password = Some(PasswordAsk { name, path, bytes, wrong: false });
                    self.password_text.clear();
                }
                Opened::WrongPassword { name, path, bytes } => {
                    self.password = Some(PasswordAsk { name, path, bytes, wrong: true });
                }
                Opened::Failed(why) => self.say(fill("{}: {}", &[&job.name, &found(&why)])),
            }
        }
    }

    fn add_tab(&mut self, id: DocId, path: Option<String>) {
        let Some(doc) = self.session.get(id) else { return };
        let mut tab = Tab::new(id, doc);
        tab.view.gaps = self.settings.gaps;
        tab.view.layout = if self.settings.continuous { Layout::Continuous } else { Layout::Single };
        self.status = fill("Opened {}", &[&doc.name]);
        self.tabs.push(tab);
        self.active = Some(self.tabs.len() - 1);
        if let Some(path) = path {
            self.settings.remember(&path);
            self.settings_changed();
        }
    }

    /// Closes a document and its tab.
    pub fn close_doc(&mut self, id: DocId) {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else { return };
        self.session.close(id);
        self.tabs.remove(index);
        self.active = match self.active {
            _ if self.tabs.is_empty() => None,
            Some(active) if active > index => Some(active - 1),
            Some(active) if active == index => Some(index.min(self.tabs.len() - 1)),
            Some(active) => Some(active),
            None => None,
        };
        self.canvas.drag = None;
        self.canvas.hover_link = None;
    }

    /// Closes a tab, asking first when the document has unsaved changes.
    pub fn request_close(&mut self, index: usize) {
        let Some(tab) = self.tabs.get(index) else { return };
        let dirty = self.session.get(tab.id).is_some_and(|doc| doc.dirty);
        if dirty {
            self.dialog = Dialog::Unsaved { ids: vec![tab.id], quitting: false };
        } else {
            self.close_doc(tab.id);
        }
    }

    pub fn request_close_all(&mut self) {
        let ids: Vec<DocId> = self.tabs.iter().map(|tab| tab.id).collect();
        let dirty: Vec<DocId> = ids.iter().copied().filter(|id| self.session.get(*id).is_some_and(|doc| doc.dirty)).collect();
        if dirty.is_empty() {
            for id in ids {
                self.close_doc(id);
            }
        } else {
            self.dialog = Dialog::Unsaved { ids: dirty, quitting: false };
        }
    }

    // ---- saving --------------------------------------------------------------------------

    /// Saves the active document where it came from; without a file, asks where to save it.
    pub fn save_active(&mut self) -> bool {
        let Some(id) = self.active_id() else { return false };
        match self.session.get(id).and_then(|doc| doc.path.clone()) {
            Some(path) => {
                self.save_to(id, &path);
                true
            }
            None => false,
        }
    }

    pub fn save_to(&mut self, id: DocId, path: &str) {
        match files::save(&mut self.session, id, path) {
            Ok(()) => {
                self.settings.remember(path);
                self.settings_changed();
                self.say(fill("Saved {}", &[&path]));
            }
            Err(why) => self.say(found(&why)),
        }
    }

    pub fn undo(&mut self) {
        let Some(id) = self.active_id() else { return };
        match self.session.undo(id) {
            Ok(label) => {
                self.after_edit();
                self.say(fill("Undid {}", &[&found(label.as_str())]));
            }
            Err(why) => self.say(found(&why.to_string())),
        }
    }

    pub fn redo(&mut self) {
        let Some(id) = self.active_id() else { return };
        match self.session.redo(id) {
            Ok(label) => {
                self.after_edit();
                self.say(fill("Redid {}", &[&found(label.as_str())]));
            }
            Err(why) => self.say(found(&why.to_string())),
        }
    }

    pub fn create_blank(&mut self) {
        match self.session.create_blank(612.0, 792.0, 1) {
            Ok(bytes) => self.open_bytes(tr("Untitled.pdf").to_string(), bytes),
            Err(why) => self.say(found(&why.to_string())),
        }
    }

    // ---- the view ------------------------------------------------------------------------

    pub fn zoom(&mut self, factor: f32) {
        self.with_canvas(|canvas, pages| canvas.zoom_about(pages, factor, None));
    }

    pub fn zoom_step(&mut self, out: bool) {
        self.zoom(if out { 1.0 / ZOOM_STEP } else { ZOOM_STEP });
    }

    pub fn zoom_mode(&mut self, mode: ZoomMode) {
        if let Some(tab) = self.active_tab() {
            tab.view.mode = mode;
        }
    }

    pub fn turn_view(&mut self, clockwise: bool) {
        if let Some(tab) = self.active_tab() {
            tab.view.turns = if clockwise { (tab.view.turns + 1) % 4 } else { (tab.view.turns + 3) % 4 };
        }
    }

    pub fn go_to_page(&mut self, page: usize) {
        self.with_canvas(|canvas, pages| canvas.go_to_page(pages, page));
    }

    pub fn step_page(&mut self, forward: bool) {
        let Some(index) = self.active else { return };
        let Some(tab) = self.tabs.get(index) else { return };
        let count = self.session.get(tab.id).map_or(0, |doc| doc.info.pages.len());
        let page = if forward { tab.view.page + 1 } else { tab.view.page.saturating_sub(1) };
        if page < count {
            self.go_to_page(page);
        }
    }

    pub fn set_tool(&mut self, tool: Tool) {
        self.canvas.tool = tool;
        self.canvas.drag = None;
        self.canvas.ink.clear();
    }

    /// Shows a panel, or hides it when it is the one already shown.
    pub fn toggle_panel(&mut self, panel: Panel) {
        self.panel = if self.panel == Some(panel) { None } else { Some(panel) };
        self.remember_panel();
    }

    pub fn show_panel(&mut self, panel: Panel) {
        self.panel = Some(panel);
        self.remember_panel();
    }

    fn remember_panel(&mut self) {
        self.settings.panel = self.panel.map(|panel| panel.name().to_string());
        self.settings_changed();
    }

    // ---- the frame -----------------------------------------------------------------------

    fn begin(&mut self, ui: &mut Ui<'_>) {
        if self.waker.is_none() {
            self.waker = Some(ui.waker());
        }
        let wanted = match self.settings.appearance.as_str() {
            "light" => Appearance::Light,
            "dark" => Appearance::Dark,
            _ => Appearance::System,
        };
        if self.applied != Some(wanted) {
            ui.set_appearance(wanted);
            self.applied = Some(wanted);
            self.appearance = wanted;
        }
        self.poll_jobs();
        export::poll(self);
        self.sync_tabs();
        if let Some(id) = keys::pressed(ui) {
            self.pending.push(id);
        }
        for path in ui.dropped_files().to_vec() {
            self.open_path(path);
        }
        self.take_file_dialogs(ui);
        if let Some(notice) = self.active_tab().and_then(|tab| tab.notice.take()) {
            self.status = found(&notice).to_string();
        }
    }

    fn take_file_dialogs(&mut self, ui: &Ui<'_>) {
        if let Some(paths) = files::chosen(ui, files::OPEN) {
            for path in paths {
                self.open_path(path);
            }
        }
        if let Some(path) = files::chosen(ui, files::SAVE_AS).and_then(|paths| paths.into_iter().next())
            && let Some(id) = self.active_id()
        {
            let path = path.to_string_lossy().into_owned();
            self.save_to(id, &path);
        }
        // The rest belong to the tools; each module says whether the file was its own.
        const TOOL_DIALOGS: [&str; 9] = [
            files::INSERT,
            files::REPLACE,
            files::ATTACHMENT,
            files::IMPORT_DATA,
            files::IMPORT_COMMENTS,
            files::EXPORT,
            files::COMBINE,
            files::CREATE_FILE,
            files::CREATE_IMAGES,
        ];
        for key in TOOL_DIALOGS {
            let Some(paths) = files::chosen(ui, key) else { continue };
            let handled = organize::file_result(self, key, &paths)
                || structure::file_result(self, key, &paths)
                || exchange::file_result(self, key, &paths)
                || forms::file_result(self, key, &paths)
                || marks::file_result(self, key, &paths)
                || protect::file_result(self, key, &paths)
                || export::file_result(self, key, &paths);
            if !handled {
                self.say(tr("Nothing was done with the chosen file"));
            }
        }
    }

    /// Drops what the document's bytes produced when it changed.
    fn sync_tabs(&mut self) {
        for tab in &mut self.tabs {
            if let Some(doc) = self.session.get(tab.id) {
                tab.sync(doc);
            }
        }
    }

    fn page_view(&mut self, ui: &mut Ui<'_>) {
        let Some(index) = self.active else {
            chrome::empty_state(self, ui);
            return;
        };
        self.canvas.blocked = dialogs::modal_open(self);
        let tool = self.canvas.tool;
        let mut picked = None;
        ui.row().fill().children(|ui| {
            picked = chrome::tool_strip(tool, ui);
            let Some(tab) = self.tabs.get_mut(index) else { return };
            let session = &self.session;
            let mut canvas = Canvas { session, tab, state: &mut self.canvas };
            canvas.show(ui);
        });
        if let Some(tool) = picked {
            self.set_tool(tool);
        }
        // The view cannot apply an edit or open a dialog; it leaves what the tools need here.
        if let Some(draft) = self.canvas.draft.take() {
            annotate::finish(self, draft);
        }
        if let Some((page, x, y)) = self.canvas.clicked.take() {
            // A click on a page may mean something to any tool; the first one that acts wins.
            let _acted = forms::clicked(self, page, x, y)
                || organize::clicked(self, page, x, y)
                || structure::clicked(self, page, x, y)
                || exchange::clicked(self, page, x, y)
                || marks::clicked(self, page, x, y)
                || protect::clicked(self, page, x, y)
                || export::clicked(self, page, x, y);
        }
    }

    fn end(&mut self) {
        if self.settings_dirty {
            self.settings.panel = self.panel.map(|panel| panel.name().to_string());
            self.settings.panel_width = self.panel_width;
            self.settings.tools_pane = self.tools_pane;
            self.settings.save();
            self.settings_dirty = false;
        }
    }
}

impl App for Shell {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.begin(ui);
        ui.column().fill().children(|ui| {
            if !self.chrome_hidden {
                chrome::tab_bar(self, ui);
                chrome::nav_bar(self, ui);
                chrome::notice(self, ui);
            }
            ui.row().fill().children(|ui| {
                if !self.chrome_hidden && self.tools_pane {
                    chrome::tools_pane(self, ui);
                }
                if !self.chrome_hidden {
                    panels::side_panel(self, ui);
                }
                self.page_view(ui);
                if !self.chrome_hidden {
                    rail::rail(self, ui);
                }
            });
            if !self.chrome_hidden {
                chrome::status_bar(self, ui);
            }
        });
        commands::run_pending(self, ui);
        dialogs::show(self, ui);
        if let Some(text) = self.toast.take() {
            ui.toast(text).duration(Duration::from_secs(4));
        }
        self.end();
    }

    fn paint(&mut self, tag: u32, frame: &mut Frame<'_>, rect: Rect) {
        if tag != CANVAS_TAG {
            return;
        }
        let Some(index) = self.active else { return };
        let Some(tab) = self.tabs.get_mut(index) else { return };
        let mut canvas = Canvas { session: &self.session, tab, state: &mut self.canvas };
        canvas.paint(frame, rect);
    }

    fn close_requested(&mut self, _window: Window) -> bool {
        let dirty: Vec<DocId> = self.tabs.iter().map(|tab| tab.id).filter(|id| self.session.get(*id).is_some_and(|doc| doc.dirty)).collect();
        if dirty.is_empty() {
            self.end();
            return true;
        }
        self.dialog = Dialog::Unsaved { ids: dirty, quitting: true };
        false
    }
}

/// The icon the title bar, the taskbar and Alt-Tab show, embedded so a copy run from anywhere
/// still carries it. The same artwork as `rpdf.exe`'s own resource, at the size Windows asks for
/// most (256 px); a corrupt or unreadable PNG leaves the window with the platform's default icon.
fn window_icon() -> Option<cpui::Bitmap> {
    const PNG: &[u8] = include_bytes!("../../../assets/app-icon/hicolor/256x256/apps/ai.storyteller.rpdf.png");
    cpui::Bitmap::from_png(PNG).ok()
}

/// Opens the window and runs the application; the files named are opened at start.
pub fn run(paths: Vec<PathBuf>) -> Result<(), cpui::Error> {
    let mut shell = Shell::new();
    for path in paths {
        shell.open_path(path);
    }
    let mut options =
        Options::new("rpdf").size(1280.0, 860.0).min_size(720.0, 480.0).app_id("com.rpdf.app").themes(crate::theme::light(), crate::theme::dark());
    if let Some(icon) = window_icon() {
        options = options.icon(icon);
    }
    cpui::run(options, shell)
}
