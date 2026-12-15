//! Pre-treatment of heavy vector pages: pages that take long to draw are rewritten, in the
//! background, into copies the renderer draws faster and that draw the same pixels.
//!
//! Engineering drawings exported by CAD tools can hold tens of millions of operators on one
//! page, often each short segment in a `q cm … Q` block of its own. The renderer reads the whole
//! page again for every tile, so every tile costs what the whole page costs. Without changing the
//! renderer, two rewrites take that cost away (`docs/research/heavy-vector-pretreatment.md`):
//!
//! - the structural rewrite (`structural`): consecutive segments that share a transform share
//!   one block, which removes most of the operators and none of the paints;
//! - regions (`cull`): for a zoomed-in tile, a copy of the page that keeps only what can paint
//!   near the tile, chosen on a grid that gets finer as the zoom grows.
//!
//! The copies live in a sidecar document (`sidecar`): the original file with the copies appended,
//! held in memory and never saved. A page is pre-treated after one of its renders took long
//! (`Pretreatment::auto`), and every copy is checked before it is used: it is drawn once at the
//! request that asked for it, and used only if every pixel equals what the original drew. A page
//! whose copy differs, or that can't be read exactly, is drawn from the original as before. The
//! document itself never changes: saving, editing, text and printing read the original.

#[cfg(not(target_arch = "wasm32"))]
mod colour;
#[cfg(not(target_arch = "wasm32"))]
mod cull;
#[cfg(not(target_arch = "wasm32"))]
mod sidecar;
#[cfg(not(target_arch = "wasm32"))]
mod store;
#[cfg(not(target_arch = "wasm32"))]
mod structural;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use store::render;

use std::sync::Arc;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Mutex, Weak};

/// When pages are pre-treated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    /// Not chosen: off, but [`Pretreatment::on_screen`] turns it to `Auto`.
    #[default]
    Unchosen,
    /// After one of a page's renders took [`store::SLOW_RENDER`] or more.
    Auto,
    Off,
    /// After any render of a page, however quick (tests and measurements).
    Eager,
}

/// The pre-treatment of heavy vector pages a renderer uses (see the module documentation).
///
/// Part of [`crate::RenderConfig`], where it is off unless chosen: [`crate::RenderConfig::on_screen`]
/// chooses [`Pretreatment::auto`] for rasters only shown on screen, and exports, OCR, printing
/// and automation, which don't use it, always draw from the original. A render pool or page
/// renderer attaches the document's
/// pre-treatment when it starts (native targets; the web build renders on one thread and never
/// pre-treats), shared by every pool and renderer of the same document bytes. The environment
/// variable `PDFCRAFT_PRETREAT` overrides [`Pretreatment::auto`]: `off` turns it off and `eager`
/// pre-treats every page drawn.
#[derive(Clone, Default)]
pub struct Pretreatment {
    mode: Mode,
    #[cfg(not(target_arch = "wasm32"))]
    store: Option<Arc<store::Store>>,
    /// The store the last pool or renderer given this value attached, for [`Pretreatment::stats`].
    #[cfg(not(target_arch = "wasm32"))]
    attached: Arc<Mutex<Weak<store::Store>>>,
}

impl std::fmt::Debug for Pretreatment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pretreatment").field("mode", &self.mode).finish_non_exhaustive()
    }
}

/// What a document's pre-treatment has done so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PretreatStats {
    /// Pages whose rewritten copy was checked and is used.
    pub pages_ready: usize,
    /// Pages being pre-treated.
    pub pages_building: usize,
    /// Pages left to the original: their copy differed or their content can't be read exactly.
    pub pages_failed: usize,
    /// Region copies checked and in use.
    pub regions: usize,
    /// Copies waiting to be built.
    pub pending: usize,
    /// Renders drawn from a page's whole copy, and from a region copy.
    pub served_page: u64,
    pub served_region: u64,
}

impl Pretreatment {
    /// Pages are pre-treated after one of their renders took long (on screen, the default).
    pub fn auto() -> Self {
        Self { mode: Mode::Auto, ..Self::default() }
    }

    /// This value for a raster only shown on screen: [`Pretreatment::auto`] unless a mode was
    /// chosen.
    #[must_use]
    pub(crate) fn on_screen(self) -> Self {
        match self.mode {
            Mode::Unchosen => Self { mode: Mode::Auto, ..self },
            _ => self,
        }
    }

    /// Nothing is pre-treated.
    pub fn off() -> Self {
        Self { mode: Mode::Off, ..Self::default() }
    }

    /// Every page drawn is pre-treated, however quick its render: for tests and measurements.
    pub fn eager() -> Self {
        Self { mode: Mode::Eager, ..Self::default() }
    }

    /// The mode after the `PDFCRAFT_PRETREAT` override.
    #[cfg(not(target_arch = "wasm32"))]
    fn effective_mode(&self) -> Mode {
        static OVERRIDE: std::sync::OnceLock<Option<Mode>> = std::sync::OnceLock::new();
        let env = *OVERRIDE.get_or_init(|| match std::env::var("PDFCRAFT_PRETREAT").ok()?.trim() {
            "off" | "0" | "false" => Some(Mode::Off),
            "eager" => Some(Mode::Eager),
            _ => None,
        });
        match (self.mode, env) {
            (Mode::Auto, Some(env)) => env,
            (mode, _) => mode,
        }
    }

    /// This value with the store of the document `bytes` attached, unless pre-treatment is off
    /// or the document needs a password (an encrypted file is never pre-treated).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn attached(&self, bytes: &Arc<Vec<u8>>, password: Option<&str>) -> Self {
        let mode = self.effective_mode();
        if matches!(mode, Mode::Off | Mode::Unchosen) || password.is_some() {
            return Self { store: None, ..self.clone() };
        }
        let store = store::Store::for_bytes(bytes, mode == Mode::Eager);
        *store::lock(&self.attached) = Arc::downgrade(&store);
        Self { store: Some(store), ..self.clone() }
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn attached(&self, _: &Arc<Vec<u8>>, _: Option<&str>) -> Self {
        self.clone()
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn store(&self) -> Option<&Arc<store::Store>> {
        self.store.as_ref()
    }

    /// What the pre-treatment attached by the last pool or renderer given this value has done.
    /// All zero before one attaches it, when it is off, and on the web.
    pub fn stats(&self) -> PretreatStats {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(store) = self.store.clone().or_else(|| store::lock(&self.attached).upgrade()) {
            return store.stats();
        }
        PretreatStats::default()
    }

    /// Why the last page or region that could not be pre-treated could not be, if one couldn't.
    pub fn last_failure(&self) -> Option<String> {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(store) = self.store.clone().or_else(|| store::lock(&self.attached).upgrade()) {
            return store.last_failure();
        }
        None
    }

    /// Waits up to `timeout` for the pre-treatment to finish what it was asked to build;
    /// returns whether it did (tests and measurements).
    pub fn wait_idle(&self, timeout: std::time::Duration) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(store) = self.store.clone().or_else(|| store::lock(&self.attached).upgrade()) {
            return store.wait_idle(timeout);
        }
        let _ = timeout;
        true
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn only_a_raster_for_the_screen_is_pretreated_unless_chosen() {
        let bytes = Arc::new(b"%PDF-1.7".to_vec());
        let config = crate::RenderConfig::default();
        // Exports, OCR and automation take the configuration as it is: they draw the original.
        assert!(config.pretreatment.attached(&bytes, None).store().is_none());
        assert_eq!(config.clone().on_screen().pretreatment.mode, Mode::Auto);
        // A mode chosen before stays.
        let off = crate::RenderConfig { pretreatment: Pretreatment::off(), ..config };
        assert_eq!(off.on_screen().pretreatment.mode, Mode::Off);
    }
}
