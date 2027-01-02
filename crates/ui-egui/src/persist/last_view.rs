//! Restore last view settings when reopening documents (Acrobat's Preferences ▸ Documents
//! option; #1767): the page, zoom and page display (with the two-page cover setting) a file was
//! last shown with, remembered by its path when its tab is closed or settings are saved, and
//! applied when the file is opened again. Desktop only: a document without a file has nothing to be found by.

use serde::Serialize;

use crate::PdfCraftApp;
use crate::canvas::{self, ViewDefaults};

/// How many files' views are remembered (the most recently closed or saved first).
const MAX_REMEMBERED: usize = 100;

/// How a file was last shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LastView {
    /// Absolute, as `last_session` keys files.
    pub path: String,
    /// 0-based.
    pub page: usize,
    /// As settings name it: `fit-width`, `fit-page` or a percentage, kept to its fraction
    /// (`62.5%`; read back by `ViewDefaults::with_zoom`).
    pub zoom: String,
    /// The page display token (`canvas::display_token`).
    pub display: String,
    /// Whether two-page view showed a cover page (the first page on its own).
    pub cover: bool,
    /// Whether the reader chose this display himself in the view, as opposed to a display
    /// the document's own initial view imposed. Entries written before this field existed
    /// read back as not chosen.
    #[serde(default)]
    pub display_chosen: bool,
}

/// As `last_session` keys files (and the web has no paths to remember).
#[cfg(not(target_arch = "wasm32"))]
fn absolute(path: &str) -> String {
    std::path::absolute(path).map_or_else(|_| path.to_string(), |p| p.to_string_lossy().into_owned())
}

#[cfg(target_arch = "wasm32")]
fn absolute(path: &str) -> String {
    path.to_string()
}

/// The zoom as settings name it. A fixed zoom keeps its fraction (62.5%, not 63%: `zoom_name`
/// rounds to whole percents), rounded to two decimals so float noise (`110.00000000000001%`)
/// never reaches the settings file.
fn zoom_text(fit: canvas::Fit, zoom: f64) -> String {
    match fit {
        canvas::Fit::None => format!("{}%", (zoom * 10_000.0).round() / 100.0),
        fit => ViewDefaults { fit, zoom, ..ViewDefaults::default() }.zoom_name(),
    }
}

impl PdfCraftApp {
    /// How view `index` shows its document now; `None` for a document without a file. In full
    /// screen, the display it will go back to, at the page reached.
    fn view_to_remember(&self, index: usize) -> Option<LastView> {
        let view = self.views.get(index)?;
        let path = self.session.get(view.id)?.path.as_deref()?;
        // PLAN: assumed `DocView::current() -> usize` and `SavedDisplay { display: PageDisplay, zoom: f64, .. }` (pdf-canvas-w8, pdf-canvas-w10); the remaining errors come from those sets not having landed.
        let shown = view.normal_display();
        Some(LastView {
            path: absolute(path),
            page: view.current(),
            zoom: zoom_text(shown.fit, shown.zoom),
            display: canvas::display_token(shown.display, shown.continuous).to_string(),
            cover: shown.cover,
            display_chosen: view.display_chosen,
        })
    }

    /// Remember how view `index` shows its document (when its tab closes).
    pub(crate) fn remember_view(&mut self, index: usize) {
        if let Some(v) = self.view_to_remember(index) {
            self.last_views.retain(|l| l.path != v.path);
            self.last_views.insert(0, v);
            self.last_views.truncate(MAX_REMEMBERED);
        }
    }

    /// The remembered views as settings store them: the open views first, as they are now
    /// (so quitting remembers them without closing their tabs), then the rest.
    pub(crate) fn last_views_to_save(&self) -> Vec<LastView> {
        let mut out: Vec<LastView> = (0..self.views.len()).filter_map(|i| self.view_to_remember(i)).collect();
        for l in &self.last_views {
            if !out.iter().any(|o| o.path == l.path) {
                out.push(l.clone());
            }
        }
        out.truncate(MAX_REMEMBERED);
        out
    }

    /// Settings are untrusted: an entry without a usable path, zoom or display is dropped, and
    /// the list is capped.
    pub(crate) fn restore_last_views(&mut self, v: &serde_json::Value) {
        let Some(list) = v.as_array() else { return };
        self.last_views = list
            .iter()
            .take(MAX_REMEMBERED)
            .filter_map(|e| {
                let path = e["path"].as_str().filter(|p| !p.is_empty())?.to_string();
                let zoom = e["zoom"].as_str().filter(|z| ViewDefaults::default().with_zoom(z).is_some())?.to_string();
                let display = e["display"].as_str().filter(|d| canvas::parse_display_token(d).is_some())?.to_string();
                let page = usize::try_from(e["page"].as_u64().unwrap_or(0)).unwrap_or(0);
                let cover = e["cover"].as_bool().unwrap_or(false);
                let display_chosen = e["display_chosen"].as_bool().unwrap_or(false);
                Some(LastView { path, page, zoom, display, cover, display_chosen })
            })
            .collect();
    }

    /// Show view `index` as its document's file was last shown, when the preference is on and
    /// the file is remembered. Applied after the document's own initial view, which it
    /// overrides: where the reader left off is what they asked to come back to.
    pub(crate) fn apply_last_view(&mut self, index: usize) {
        if !self.restore_last_view {
            return;
        }
        let Some(view) = self.views.get(index) else { return };
        let Some(doc) = self.session.get(view.id) else { return };
        let Some(path) = doc.path.as_deref().map(absolute) else { return };
        let pages = doc.info.pages.len();
        let Some(last) = self.last_views.iter().find(|l| l.path == path).cloned() else { return };
        // Split panes of one file save one record each, so several records can share a
        // path. The page and zoom come from the first record, as before; the display
        // comes from the first record whose display the reader chose, when there is one,
        // so an unchosen pane saved ahead of a chosen one cannot hide his choice (#5985).
        let chosen = self.last_views.iter().find(|l| l.path == path && l.display_chosen).cloned();
        let display_from = chosen.as_ref().unwrap_or(&last);
        let Some(view) = self.views.get_mut(index) else { return };
        if !self.always_default_view {
            // A page display the reader deliberately set in Preferences stands over a
            // remembered display he did not choose (#5985). A display he chose in this
            // document stands over the Preferences default: the later, narrower choice is
            // his current word on this file.
            if !self.view_defaults_explicit || display_from.display_chosen {
                if let Some((display, continuous)) = canvas::parse_display_token(&display_from.display) {
                    view.view.display = display;
                    view.view.continuous = continuous;
                }
                view.view.cover = display_from.cover;
                view.display_chosen = display_from.display_chosen;
            }
            if let Some(defaults) = ViewDefaults::default().with_zoom(&last.zoom) {
                match defaults.fit {
                    canvas::Fit::None => {
                        view.view.fit = canvas::Fit::None;
                        view.view.zoom = defaults.zoom;
                    }
                    fit => view.view.fit = fit,
                }
            }
            let current = view.current();
            view.view.go_to(current);
        }
        if last.page < pages {
            view.go_to_page(last.page);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixed zoom of 110 % is stored as `110%`, not with float noise, and reads back as the same zoom.
    #[test]
    fn a_fixed_zoom_round_trips_without_float_noise() {
        for zoom in [1.1_f64, 0.625, 1.0, 0.07 + 0.01] {
            let text = zoom_text(canvas::Fit::None, zoom);
            let decimals = text.trim_end_matches('%').split_once('.').map_or(0, |(_, d)| d.len());
            assert!(decimals <= 2, "{text}");
            let back = ViewDefaults::default().with_zoom(&text).expect("parses back");
            assert_eq!(back.fit, canvas::Fit::None);
            assert!((back.zoom - zoom).abs() < 0.00006, "{text} -> {}", back.zoom);
        }
        assert_eq!(zoom_text(canvas::Fit::None, 1.1), "110%");
        assert_eq!(zoom_text(canvas::Fit::None, 0.625), "62.5%");
    }
}
