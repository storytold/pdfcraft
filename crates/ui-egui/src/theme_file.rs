//! A theme file the user chose (Preferences ▸ Appearance ▸ Theme file, `ui.set theme-file`,
//! `--theme-file`): read and checked by `pdfcraft_ui_common::theme`, then watched so that edits
//! to it show while PdfCraft runs.
//!
//! A file that can't be read, isn't a valid theme or can't be made readable is never drawn:
//! the theme last drawn stays (the built-in one, or the file's last good version), and the error
//! is kept for Preferences, `ui.state` and a notice. Colours the checker had to correct are drawn
//! corrected and reported the same way.

use std::path::{Path, PathBuf};

use pdfcraft_ui_common::theme::{self, Theme};

/// How often the chosen file is looked at (its metadata only).
#[cfg(not(target_arch = "wasm32"))]
const POLL: std::time::Duration = std::time::Duration::from_millis(500);
/// How long a changed file must stay the same before it is read: editors write in steps.
#[cfg(not(target_arch = "wasm32"))]
const SETTLE: std::time::Duration = std::time::Duration::from_millis(60);

/// Read and resolve the theme at `path`.
pub fn read(path: &Path) -> Result<Theme, String> {
    let bytes = pdfcraft_ui_common::read_capped(path, theme::MAX_BYTES)?;
    theme::load(&bytes).map_err(|p| format!("{}: {p}", path.display()))
}

/// What a reload did.
#[derive(Debug, PartialEq)]
pub enum Reload {
    /// The new version is drawn; these colours were corrected so that they read.
    Applied { corrections: Vec<String> },
    /// The new version was refused; the theme drawn before stays.
    Kept { error: String },
}

pub struct ThemeFile {
    pub path: PathBuf,
    /// The version drawn: the file's last good contents. `None` while it has never loaded.
    pub theme: Option<Theme>,
    /// Why the file's current contents are not drawn.
    pub error: Option<String>,
    #[cfg(not(target_arch = "wasm32"))]
    watch: Option<watch::Watch>,
    /// The file as it was just before it was read: the watcher's starting point, so an edit
    /// made before the watcher starts is still seen.
    #[cfg(not(target_arch = "wasm32"))]
    read_as: Option<watch::Stamp>,
    /// The watcher couldn't start: not tried again on every frame.
    #[cfg(not(target_arch = "wasm32"))]
    watch_failed: bool,
}

impl std::fmt::Debug for ThemeFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThemeFile").field("path", &self.path).field("theme", &self.theme).field("error", &self.error).finish_non_exhaustive()
    }
}

impl ThemeFile {
    /// A theme file chosen now: refused (and nothing changes) unless it loads.
    pub fn open(path: &Path) -> Result<Self, String> {
        #[cfg(not(target_arch = "wasm32"))]
        let read_as = watch::stamp(path);
        let theme = read(path)?;
        #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
        let mut file = Self::with(path, Some(theme), None);
        #[cfg(not(target_arch = "wasm32"))]
        {
            file.read_as = read_as;
        }
        Ok(file)
    }

    /// A theme file remembered from the last run: kept even if it doesn't load now, so that
    /// fixing the file brings it back while the app runs.
    pub fn remembered(path: &Path) -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        let read_as = watch::stamp(path);
        #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
        let mut file = match read(path) {
            Ok(theme) => Self::with(path, Some(theme), None),
            Err(e) => Self::with(path, None, Some(e)),
        };
        #[cfg(not(target_arch = "wasm32"))]
        {
            file.read_as = read_as;
        }
        file
    }

    fn with(path: &Path, theme: Option<Theme>, error: Option<String>) -> Self {
        Self {
            path: path.to_path_buf(),
            theme,
            error,
            #[cfg(not(target_arch = "wasm32"))]
            watch: None,
            #[cfg(not(target_arch = "wasm32"))]
            read_as: None,
            #[cfg(not(target_arch = "wasm32"))]
            watch_failed: false,
        }
    }

    /// Take a new version of the file's bytes (or why it couldn't be read).
    pub fn reload(&mut self, bytes: Result<Vec<u8>, String>) -> Reload {
        let loaded = bytes.and_then(|b| theme::load(&b).map_err(|p| format!("{}: {p}", self.path.display())));
        match loaded {
            Ok(theme) => {
                let corrections = theme.corrections.iter().map(|c| c.message()).collect();
                self.theme = Some(theme);
                self.error = None;
                Reload::Applied { corrections }
            }
            Err(error) => {
                self.error = Some(error.clone());
                Reload::Kept { error }
            }
        }
    }

    /// A new version from the watcher, if there is one. Starts the watcher on first use.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn poll(&mut self, ctx: &egui::Context) -> Option<Reload> {
        if self.watch.is_none() && !self.watch_failed {
            self.watch = watch::Watch::start(self.path.clone(), self.read_as, ctx.clone());
            self.watch_failed = self.watch.is_none();
        }
        let bytes = self.watch.as_ref()?.latest()?;
        Some(self.reload(bytes))
    }

    /// The web build has no files to watch.
    #[cfg(target_arch = "wasm32")]
    pub fn poll(&mut self, _ctx: &egui::Context) -> Option<Reload> {
        None
    }

    /// What `ui.state` reports.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "path": self.path.display().to_string(),
            "name": self.theme.as_ref().map(|t| t.spec.name.clone()),
            "base": self.theme.as_ref().map(|t| t.spec.base.name()),
            "loaded": self.theme.is_some(),
            "corrections": self.theme.as_ref().map(|t| t.corrections.iter().map(|c| c.to_json()).collect::<Vec<_>>()).unwrap_or_default(),
            "error": self.error,
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod watch {
    //! One thread per chosen theme file looks at its length and modification time every
    //! [`POLL`]. A change that has settled is read (capped) and handed to the UI thread, which is
    //! woken. The thread ends within one poll of the watch being dropped.

    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Receiver, TryRecvError};
    use std::time::SystemTime;

    use super::{POLL, SETTLE};

    /// A version of the file, told apart without reading it.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) struct Stamp {
        len: u64,
        modified: Option<SystemTime>,
    }

    pub(super) fn stamp(path: &Path) -> Option<Stamp> {
        let meta = std::fs::metadata(path).ok().filter(std::fs::Metadata::is_file)?;
        Some(Stamp { len: meta.len(), modified: meta.modified().ok() })
    }

    pub(super) struct Watch {
        stop: Arc<AtomicBool>,
        rx: Receiver<Result<Vec<u8>, String>>,
    }

    impl Watch {
        /// `None` when the thread can't start: the theme stays as loaded, just not watched.
        /// `read_as`: the file's stamp when the version drawn was read; a different one is news.
        pub(super) fn start(path: PathBuf, read_as: Option<Stamp>, ctx: egui::Context) -> Option<Self> {
            let stop = Arc::new(AtomicBool::new(false));
            let (tx, rx) = mpsc::channel();
            let flag = Arc::clone(&stop);
            let spawned = std::thread::Builder::new().name("theme-file-watch".into()).spawn(move || {
                let mut last = read_as;
                loop {
                    std::thread::sleep(POLL);
                    if flag.load(Ordering::Relaxed) {
                        return;
                    }
                    let now = stamp(&path);
                    if now == last {
                        continue;
                    }
                    std::thread::sleep(SETTLE);
                    if stamp(&path) != now {
                        // Still being written: look again next poll.
                        continue;
                    }
                    last = now;
                    let bytes = match now {
                        Some(_) => pdfcraft_ui_common::read_capped(&path, pdfcraft_ui_common::theme::MAX_BYTES),
                        None => Err(format!("{} is missing or not a file", path.display())),
                    };
                    if tx.send(bytes).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            });
            match spawned {
                Ok(_) => Some(Self { stop, rx }),
                Err(e) => {
                    log::warn!("could not watch the theme file: {e}");
                    None
                }
            }
        }

        /// The newest version sent, skipping older ones still queued.
        pub(super) fn latest(&self) -> Option<Result<Vec<u8>, String>> {
            let mut newest = None;
            loop {
                match self.rx.try_recv() {
                    Ok(bytes) => newest = Some(bytes),
                    Err(TryRecvError::Empty | TryRecvError::Disconnected) => return newest,
                }
            }
        }
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "version = 1\nname = \"Plum\"\nbase = \"dark\"\n[colors]\naccent = \"#7A3E9D\"\n";

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pdfcraft-theme-file-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("theme.toml")
    }

    #[test]
    fn a_broken_file_is_refused_and_a_broken_reload_keeps_the_last_good_theme() {
        let path = temp("reload");
        std::fs::write(&path, "version = 1\nname = \"x\"\nbase = \"blue\"\n").unwrap();
        let err = ThemeFile::open(&path).unwrap_err();
        assert!(err.contains("base") && err.contains("light"), "{err}");
        // Remembered from the last run: kept, not drawn, with its error.
        let remembered = ThemeFile::remembered(&path);
        assert!(remembered.theme.is_none() && remembered.error.is_some());

        std::fs::write(&path, GOOD).unwrap();
        let mut file = ThemeFile::open(&path).unwrap();
        assert_eq!(file.theme.as_ref().unwrap().spec.name, "Plum");
        let kept = file.reload(Ok(b"version = 1\nname = \"Plum\"\nbase = \"dark\"\nscript = \"x\"\n".to_vec()));
        assert!(matches!(&kept, Reload::Kept { error } if error.contains("script")), "{kept:?}");
        assert_eq!(file.theme.as_ref().unwrap().spec.name, "Plum");
        assert!(file.to_json()["error"].as_str().unwrap().contains("script"));
        // Fixed: drawn again, the error gone; a correction is reported.
        let applied = file.reload(Ok(b"version = 1\nname = \"Pale\"\nbase = \"light\"\n[colors]\ntext = \"#DDDDDD\"\n".to_vec()));
        assert!(matches!(&applied, Reload::Applied { corrections } if corrections.len() == 1), "{applied:?}");
        assert!(file.error.is_none());
        assert_eq!(file.to_json()["name"], "Pale");
        assert_eq!(file.to_json()["corrections"].as_array().unwrap().len(), 1);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_edit_to_the_file_is_picked_up_while_running() {
        let path = temp("watch");
        std::fs::write(&path, GOOD).unwrap();
        let mut file = ThemeFile::open(&path).unwrap();
        let ctx = egui::Context::default();
        // Edited before the watcher has started (it starts on the first poll): still seen. A
        // different length, so the change shows even where modification times are coarse.
        std::fs::write(&path, GOOD.replace("Plum", "Plum two")).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let reload = loop {
            if let Some(r) = file.poll(&ctx) {
                break r;
            }
            assert!(std::time::Instant::now() < deadline, "the watcher never saw the edit");
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        assert_eq!(reload, Reload::Applied { corrections: vec![] });
        assert_eq!(file.theme.as_ref().unwrap().spec.name, "Plum two");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
