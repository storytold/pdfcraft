//! Preferences ▸ Appearance ▸ Interface font ▸ Fonts on this device: reading the installed
//! families and loading the one picked.
//!
//! The list is read on a worker thread (`pidf-fonts`) when Preferences opens, and again each time
//! it opens; until it is read the list says "Scanning fonts…". It is kept for the session only:
//! it isn't saved, logged or reported anywhere, only the family picked is saved, by name
//! ([`crate::theme::UiFont::Installed`]). A saved family is looked for when PiDF starts; one that
//! isn't installed here (a settings file from another computer) leaves the interface in Inter,
//! with a notice, and keeps its name until another font is picked.
//!
//! The picked family's three faces are read on the worker too, at most three files, and checked
//! before egui sees them (`system_fonts::families::load`). Both jobs run behind a last-resort
//! `catch_unwind`: a font file is untrusted input.

use std::sync::{Arc, Mutex, PoisonError};

use egui::FontData;

use crate::PiDFApp;
use crate::theme::UiFont;

#[cfg(not(target_arch = "wasm32"))]
use crate::system_fonts::families::{self, Scan};

/// What the web build knows of installed fonts: nothing.
#[cfg(target_arch = "wasm32")]
#[derive(Clone, Debug, Default)]
pub struct Scan {
    pub families: Vec<Family>,
    pub incomplete: bool,
}

#[cfg(target_arch = "wasm32")]
#[derive(Clone, Debug)]
pub struct Family {
    pub name: String,
}

#[cfg(target_arch = "wasm32")]
impl Scan {
    pub fn family(&self, _name: &str) -> Option<&Family> {
        None
    }
}

type Faces = [Arc<FontData>; 3];
type Slot<T> = Arc<Mutex<Option<T>>>;

/// The installed families and the picked one's faces.
#[derive(Default)]
pub struct InstalledFonts {
    /// The last list read.
    pub(crate) scan: Option<Arc<Scan>>,
    /// A list being read.
    scanning: Option<Slot<Scan>>,
    /// The picked family's faces, once read: its name and the faces.
    pub(crate) loaded: Option<(String, Faces)>,
    /// A family whose faces are being read.
    loading: Option<(String, Slot<Result<Faces, String>>)>,
    /// A picked family that isn't installed here or couldn't be read.
    pub(crate) missing: Option<String>,
    /// Whether Preferences was open last frame (each opening reads the list again).
    prefs_open: bool,
}

impl InstalledFonts {
    /// Whether the list is being read.
    pub(crate) fn is_scanning(&self) -> bool {
        self.scanning.is_some()
    }

    /// The faces to draw the interface in when `font` is an installed family that has been read.
    pub(crate) fn faces_for(&self, font: &UiFont) -> Option<&Faces> {
        match (font, &self.loaded) {
            (UiFont::Installed(name), Some((loaded, faces))) if loaded == name => Some(faces),
            _ => None,
        }
    }

    /// The name of the installed family the interface fonts can be drawn in now.
    pub(crate) fn loaded_name(&self) -> Option<&str> {
        self.loaded.as_ref().map(|(name, _)| name.as_str())
    }
}

/// Whether this build and this run may list installed fonts at all: not on the web, and not
/// with `PIDF_SYSTEM_FONTS=0` (which published screenshots use).
pub(crate) fn device_fonts_offered() -> bool {
    #[cfg(target_arch = "wasm32")]
    return false;
    #[cfg(not(target_arch = "wasm32"))]
    !crate::system_fonts::switched_off()
}

impl PiDFApp {
    /// Start reading the installed families, unless a read is under way.
    pub(crate) fn start_font_scan(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            if self.installed_fonts.scanning.is_some() {
                return;
            }
            let dirs = self.font_dirs.clone().unwrap_or_else(families::system_dirs);
            let slot: Slot<Scan> = Arc::default();
            let out = slot.clone();
            let ctx = self.ctx.clone();
            let work = move || {
                let scan = std::panic::catch_unwind(|| families::scan(&dirs, &families::Limits::default())).unwrap_or_default();
                *out.lock().unwrap_or_else(PoisonError::into_inner) = Some(scan);
                if let Some(ctx) = ctx {
                    ctx.request_repaint();
                }
            };
            if self.run_inline {
                work();
            } else if std::thread::Builder::new().name("pidf-fonts".into()).spawn(work).is_err() {
                // No worker: the list stays as it was.
                return;
            }
            self.installed_fonts.scanning = Some(slot);
        }
    }

    /// Each frame: take a finished list or set of faces, read the list again when Preferences
    /// opens, and look for the picked family's faces.
    pub(crate) fn poll_installed_fonts(&mut self) {
        let prefs_open = self.dialog == Some(crate::Dialog::Preferences);
        if prefs_open && !self.installed_fonts.prefs_open && device_fonts_offered() {
            self.start_font_scan();
        }
        self.installed_fonts.prefs_open = prefs_open;
        let fonts = &mut self.installed_fonts;
        let finished = fonts.scanning.as_ref().and_then(|slot| slot.lock().unwrap_or_else(PoisonError::into_inner).take());
        if let Some(scan) = finished {
            fonts.scan = Some(Arc::new(scan));
            fonts.scanning = None;
        }
        let UiFont::Installed(name) = self.ui_font.clone() else {
            // Another font: the installed one's bytes aren't kept.
            self.installed_fonts.loaded = None;
            self.installed_fonts.loading = None;
            self.installed_fonts.missing = None;
            return;
        };
        if self.installed_fonts.loaded_name() == Some(name.as_str()) {
            return;
        }
        if let Some((loading, slot)) = &self.installed_fonts.loading {
            if *loading != name {
                self.installed_fonts.loading = None;
            } else {
                let result = slot.lock().unwrap_or_else(PoisonError::into_inner).take();
                match result {
                    Some(Ok(faces)) => {
                        self.installed_fonts.loaded = Some((name, faces));
                        self.installed_fonts.loading = None;
                        self.installed_fonts.missing = None;
                    }
                    Some(Err(reason)) => {
                        self.installed_fonts.loading = None;
                        self.font_missing(&name, Some(&reason));
                    }
                    None => {}
                }
                return;
            }
        }
        if self.installed_fonts.missing.as_deref() == Some(name.as_str()) {
            return;
        }
        match self.installed_fonts.scan.clone() {
            Some(scan) => match scan.family(&name) {
                Some(family) => self.load_family(name, family),
                None => self.font_missing(&name, None),
            },
            // Not read yet (PiDF just started with an installed family saved): read it now.
            None if self.installed_fonts.scanning.is_none() && device_fonts_offered() => self.start_font_scan(),
            None if !device_fonts_offered() => self.font_missing(&name, None),
            None => {}
        }
    }

    /// Read the faces of `family` (picked as `name`) on the worker.
    #[cfg(not(target_arch = "wasm32"))]
    fn load_family(&mut self, name: String, family: &families::Family) {
        let Some(faces) = family.ui_faces().map(|faces| faces.map(Clone::clone)) else {
            self.font_missing(&name, None);
            return;
        };
        let slot: Slot<Result<Faces, String>> = Arc::default();
        let out = slot.clone();
        let ctx = self.ctx.clone();
        let work = move || {
            let [a, b, c] = &faces;
            let result = std::panic::catch_unwind(|| families::load([a, b, c], crate::system_fonts::MAX_BYTES))
                .unwrap_or_else(|_| Err("the font could not be read".to_owned()));
            *out.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        };
        if self.run_inline {
            work();
        } else if std::thread::Builder::new().name("pidf-fonts".into()).spawn(work).is_err() {
            self.font_missing(&name, None);
            return;
        }
        self.installed_fonts.loading = Some((name, slot));
    }

    #[cfg(target_arch = "wasm32")]
    fn load_family(&mut self, name: String, _family: &Family) {
        self.font_missing(&name, None);
    }

    /// The picked family `name` isn't installed here, or (`reason`) couldn't be read: the
    /// interface stays in Inter, the name stays saved, and the notice says so once.
    fn font_missing(&mut self, name: &str, reason: Option<&str>) {
        self.installed_fonts.missing = Some(name.to_owned());
        match reason {
            Some(reason) => {
                self.notify_fmt("The interface font {name} couldn't be read ({reason}), so Inter is used.", &[("name", name), ("reason", reason)])
            }
            None => self.notify_fmt("The interface font {name} isn't installed on this device, so Inter is used.", &[("name", name)]),
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[allow(clippy::expect_used, reason = "a test's fixture")]
    fn fonts_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("pidf-font-worker-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("folder");
        let dancing = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts/DancingScript.ttf");
        std::fs::copy(dancing, dir.join("DancingScript.ttf")).expect("copy");
        dir
    }

    /// The list is read when Preferences opens, on the `pidf-fonts` worker, never on the
    /// window's thread: the frame that opens Preferences doesn't wait for it, and says it is
    /// scanning until it lands. Inline (tests), it is there at once.
    #[test]
    fn the_scan_runs_on_a_worker_when_preferences_opens() {
        let dir = fonts_dir("worker");
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1000.0, 800.0)).build_eframe(|_cc| PiDFApp::new());
        h.state_mut().font_dirs = Some(vec![dir.clone()]);
        h.run_steps(2);
        assert!(h.state().installed_fonts.scan.is_none(), "nothing is read before Preferences opens");
        h.state_mut().dialog = Some(crate::Dialog::Preferences);
        h.step();
        assert!(h.state().installed_fonts.is_scanning(), "the frame that opens Preferences starts it and moves on");
        let start = Instant::now();
        while h.state().installed_fonts.scan.is_none() && start.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(10));
            h.step();
        }
        let scan = h.state().installed_fonts.scan.clone().expect("the list arrives");
        assert_eq!(scan.thread.as_deref(), Some("pidf-fonts"), "read on the worker");
        assert_ne!(scan.thread, std::thread::current().name().map(str::to_owned));
        assert!(scan.family("Dancing Script").is_some());
        // Read again the next time Preferences opens.
        h.state_mut().dialog = None;
        h.run_steps(2);
        h.state_mut().dialog = Some(crate::Dialog::Preferences);
        h.step();
        assert!(h.state().installed_fonts.is_scanning(), "each opening reads the list again");

        let mut inline = PiDFApp::new();
        inline.run_inline = true;
        inline.font_dirs = Some(vec![dir.clone()]);
        inline.start_font_scan();
        inline.poll_installed_fonts();
        assert!(inline.installed_fonts.scan.as_ref().is_some_and(|s| s.thread != Some("pidf-fonts".into())), "inline in tests");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The list stays on this machine: it isn't in the saved settings or in `ui.state`, only the
    /// picked family's name is.
    #[test]
    fn only_the_picked_name_leaves_the_app() {
        let dir = fonts_dir("private");
        let mut app = PiDFApp::new();
        app.run_inline = true;
        app.font_dirs = Some(vec![dir.clone()]);
        app.start_font_scan();
        app.poll_installed_fonts();
        assert!(!app.persist().contains("Dancing Script"), "the list isn't saved");
        app.ui_font = UiFont::Installed("Dancing Script".into());
        let saved = app.persist();
        assert_eq!(saved.matches("Dancing Script").count(), 1, "{saved}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
