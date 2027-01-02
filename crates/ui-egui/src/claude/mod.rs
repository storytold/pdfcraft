//! The Claude panel: chat tabs that ask the user's own `claude` command about the open documents.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::Receiver;

use menus::Menu;
use run::{Activity, Runner, TurnEvent};
use store::Chats;

mod bar;
pub mod cache;
pub mod composer;
pub mod context;
pub mod draft;
mod face;
mod field;
pub mod markdown;
pub mod mention;
pub mod menus;
pub mod model;
pub mod pages;
pub mod panel;
mod pictures;
mod rewind;
pub mod run;
pub mod store;
pub mod tint;
pub mod transcript;
pub mod turn;

pub use tint::{Tint, paint_tint};

/// The panel's state, kept on the app: it belongs to the whole window, not to one document.
pub struct ClaudeState {
    pub open: bool,
    pub chats: Chats,
    /// Where `claude_chats.json` is saved.
    pub settings_dir: PathBuf,
    /// The cache root: page text, pictures and the MCP config.
    pub root: PathBuf,
    pub runner: Runner,
    /// The tab index and the events of the turn that is running.
    pub running: Option<(usize, Receiver<TurnEvent>)>,
    /// The request of the running turn, to stop it and to ask again without a stale session.
    pub active: Option<Active>,
    /// What Claude did since the running turn's last text.
    pub activity: Vec<Activity>,
    /// Caches being written, by cache key.
    pub caching: HashMap<String, Receiver<Option<PathBuf>>>,
    pub input: String,
    /// The pictures pasted into `input`.
    pub pasted: draft::Pasted,
    /// The textures of the pictures on screen.
    textures: std::cell::RefCell<pictures::Textures>,
    /// What to do with the text just selected in the conversation.
    bar: Option<bar::Bar>,
    /// Where the press was that may be selecting text in the conversation.
    pressed: Option<egui::Pos2>,
    /// The sent question that is being changed.
    editing: Option<rewind::Editing>,
    /// What a rewind or a fork replaced.
    undo: Option<rewind::Undo>,
    /// Send what is in the input as soon as the text of its document is read.
    pub send_when_ready: bool,
    /// The popover that is open, and the control that opened it.
    pub menu: Option<Menu>,
    menu_opener: Option<egui::Id>,
    /// The open menu has not taken the focus yet.
    menu_fresh: bool,
    /// The file pickers that are open, each with the chat it adds to while there is one.
    picking: Vec<(u64, Option<usize>)>,
    /// The `@` menu.
    mention: Mention,
    /// Where the caret of the input is, as a byte offset; writing it moves the caret.
    caret: Option<usize>,
    /// Escape was pressed in the input this pass.
    escaped: bool,
    /// The status last announced to a screen reader.
    announced: Option<String>,
    /// Tabs that were offered `@this-doc` already, so removing it sticks.
    pub auto_doc: HashSet<usize>,
    /// The comment popover, while it is open.
    pub asking: Option<Asking>,
    /// The (turn, chip) of the active chat last clicked, tinted on its page.
    pub shown_turn: Option<(usize, usize)>,
}

/// What the running turn needs besides its events.
pub struct Active {
    pub request: run::TurnRequest,
    /// The prompt for a new session, which has to be told what was said before.
    anew: String,
    /// The last message Claude completed.
    message: Option<String>,
    /// The `claude` command said which session it is in: `--resume` found its conversation.
    pub session_seen: bool,
    /// Asked again once without `--resume`.
    pub retried: bool,
}

impl Drop for ClaudeState {
    /// The `claude` command must not outlive the app.
    fn drop(&mut self) {
        self.stop_running();
    }
}

/// A comment waiting for its optional note: the popover over the page it was made on.
pub struct Asking {
    pub view: usize,
    pub page: usize,
    /// Where the popover is anchored, in the page's view space.
    pub at: [f64; 2],
    pub draft: String,
    pub chip: context::Chip,
}

/// The state of the `@` menu.
#[derive(Default)]
struct Mention {
    /// The row that Enter picks.
    at: usize,
    /// The keys moved `at`: the list scrolls to it.
    moved: bool,
    /// What `at` was chosen among.
    query: String,
    /// Where the `@` is whose menu was closed; it stays closed.
    dismissed: Option<usize>,
    /// The folder of the active document and its files, read when the menu opens.
    folder: Option<(PathBuf, Vec<PathBuf>)>,
}

impl ClaudeState {
    /// The shapes to tint for the document `doc_path` (or, unsaved, `name`): the comments waiting to be sent, the
    /// popover's and the chip last clicked in the history. Text quads are in user space here; the panel turns them
    /// into view space for the page.
    pub fn tints_for(&self, doc_path: Option<&std::path::Path>, name: &str) -> Vec<(usize, Tint)> {
        let tab = &self.chats.tabs[self.chats.active.min(self.chats.tabs.len() - 1)];
        let shown = self.shown_turn.and_then(|(t, c)| tab.turns.get(t)?.chips.get(c));
        let mut out = Vec::new();
        for chip in tab.pending.iter().chain(self.asking.as_ref().map(|a| &a.chip)).chain(shown) {
            match chip {
                context::Chip::Text { doc_path: p, name: n, page, quads, .. } if same(p.as_deref(), n, doc_path, name) => {
                    out.push((*page, Tint::Quads(quads.clone())));
                }
                context::Chip::Area { doc_path: p, name: n, page, rect, .. } if same(p.as_deref(), n, doc_path, name) => {
                    out.push((*page, Tint::Rect(*rect)));
                }
                _ => {}
            }
        }
        out
    }

    pub fn new(settings_dir: PathBuf, runner: Runner) -> Self {
        let chats = store::load(&settings_dir);
        let root = cache::cache_root().unwrap_or_else(|| std::env::temp_dir().join("pdfcraft-claude"));
        ClaudeState {
            open: false,
            chats,
            settings_dir,
            root,
            runner,
            running: None,
            active: None,
            activity: Vec::new(),
            caching: HashMap::new(),
            input: String::new(),
            pasted: draft::Pasted::default(),
            textures: std::cell::RefCell::default(),
            bar: None,
            pressed: None,
            editing: None,
            undo: None,
            send_when_ready: false,
            menu: None,
            menu_opener: None,
            menu_fresh: false,
            picking: Vec::new(),
            mention: Mention::default(),
            caret: None,
            escaped: false,
            announced: None,
            auto_doc: HashSet::new(),
            asking: None,
            shown_turn: None,
        }
    }

    /// Opens `menu` from the control `opener`, or closes it when it is open already.
    fn toggle_menu(&mut self, menu: Menu, opener: Option<egui::Id>) {
        self.menu = (self.menu != Some(menu)).then_some(menu);
        self.menu_opener = opener;
        self.menu_fresh = self.menu.is_some();
    }

    /// Whether the answer of the chat that is showing is still coming.
    pub fn answering_here(&self) -> bool {
        self.running.as_ref().is_some_and(|(chat, _)| *chat == self.chats.active)
    }

    /// Kills the running turn's process, if there is one.
    pub fn stop_running(&mut self) {
        if let Some(active) = self.active.take() {
            active.request.cancel.cancel();
        }
        self.running = None;
    }

    pub fn set_runner(&mut self, runner: Runner) {
        self.runner = runner;
    }
}

/// Whether a chip's document is the one with `path` (or, unsaved, `name`).
fn same(chip_path: Option<&std::path::Path>, chip_name: &str, path: Option<&std::path::Path>, name: &str) -> bool {
    match chip_path {
        Some(p) => path == Some(p),
        None => path.is_none() && chip_name == name,
    }
}

/// A temp folder for unit tests (the `tempfile` crate is a dev-dependency on Linux only).
#[cfg(test)]
pub mod tmp {
    use std::path::{Path, PathBuf};

    pub struct TempDir(PathBuf);

    pub fn dir() -> TempDir {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("pdfcraft-claude-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }

    impl TempDir {
        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
