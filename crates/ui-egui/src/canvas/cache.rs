// PLAN: `craft::text::find::FindMatches` needs the facade's `text` feature and craft-text's `find` feature in the app's Cargo.toml (pdf-hub-w1 owns the manifest); every other error here is a `DocView` field (`view`, `placed`, `revisions`, `reports`, `text_queue`, `text`) that pdf-canvas-w8's `DocView` hunk adds
use craft::host::queue::{Priority, QueueCounts};
use craft::text::find::FindMatches;
use craft::ui::primitives::textures::TextureState;
use pdfcraft_render::text::selection::SelectionLayout;

use super::{Arc, Color32, DocView, HashSet, PT, PageText, TextLink};

/// At most this many text layers are cached beyond visible, selected and matched pages.
/// Text layers are glyph structs, far smaller than rasters.
pub(super) const MAX_CACHED_TEXT_PAGES: usize = 24;

/// Pages whose raster would exceed this many device pixels on a side are drawn in tiles.
pub(crate) const TILE_THRESHOLD: f32 = 4096.0;

/// Longest side of the backdrop drawn under tiles, and of a live page preview (signature drag).
pub(crate) const BASE_SIDE: f32 = 2048.0;

/// What a text-layer job found: the layer, or why there is none.
#[derive(Default)]
pub(crate) struct TextOutcome {
    text: Option<Arc<PageText>>,
    layout: Option<SelectionLayout>,
    error: Option<String>,
    cut: bool,
}

#[cfg(all(feature = "layout-model", not(target_arch = "wasm32")))]
mod semantic {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;

    use craft::host::queue::JobQueue;
    use pdfcraft_render::PageRenderer;
    use pdfcraft_render::vision::{LayoutProvider, PpDocLayoutV4, TableProvider, TableTransformer, VisionError};

    /// Page analyses kept across sessions, keyed by the document's bytes, the page, the settings that change its
    /// picture and the models' revisions: a document opened again is not analyzed again. Entries are checked when
    /// read, and only files named like an entry are ever removed.
    mod store {
        use std::path::{Path, PathBuf};

        use pdfcraft_render::RenderConfig;
        use pdfcraft_render::vision::{VisionLayout, cache_key};

        /// Entries kept at most (a few kilobytes each); past it the oldest tenth goes.
        const MAX_ENTRIES: usize = 4096;

        fn dir() -> Option<PathBuf> {
            crate::settings::cache_dir("Layout")
        }

        pub(super) fn key(digest: &[u8; 32], page: usize, config: &RenderConfig, layout: &str, tables: Option<&str>) -> String {
            // What is drawn on the analyzed raster; reading colours are off for analysis, and the password is no part.
            let context = format!(
                "{layout}\u{1f}{tables:?}\u{1f}{:?}\u{1f}{}\u{1f}{:?}\u{1f}{:?}\u{1f}{}",
                config.layers, config.hide_comments, config.annotations, config.appearances, config.system_fonts
            );
            cache_key(digest, page, &context)
        }

        pub(super) fn read(key: &str) -> Option<VisionLayout> {
            VisionLayout::from_bytes(&std::fs::read(dir()?.join(key)).ok()?)
        }

        pub(super) fn write(key: &str, layout: &VisionLayout) {
            let Some(dir) = dir() else { return };
            if std::fs::create_dir_all(&dir).is_err() {
                return;
            }
            if craft::atomic::atomic_write(&dir.join(key), &layout.to_bytes()).is_ok() {
                prune(&dir);
            }
        }

        fn prune(dir: &Path) {
            let Ok(entries) = std::fs::read_dir(dir) else { return };
            let entry = |name: &std::ffi::OsStr| name.to_str().is_some_and(|n| n.len() == 64 && n.bytes().all(|b| b.is_ascii_hexdigit()));
            let mut files: Vec<_> =
                entries.flatten().filter(|e| entry(&e.file_name())).filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).collect();
            if files.len() <= MAX_ENTRIES {
                return;
            }
            files.sort();
            for (_, path) in &files[..files.len() - MAX_ENTRIES * 9 / 10] {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    use super::{Arc, DocView, HashSet, PageText, Priority, SelectionLayout};

    #[derive(Default)]
    struct DocumentDigest {
        bytes: std::sync::Weak<Vec<u8>>,
        value: Arc<OnceLock<[u8; 32]>>,
    }

    impl DocumentDigest {
        fn for_document(&mut self, bytes: &Arc<Vec<u8>>) -> Arc<OnceLock<[u8; 32]>> {
            let current = Arc::downgrade(bytes);
            if !self.bytes.ptr_eq(&current) {
                self.bytes = current;
                self.value = Arc::default();
            }
            self.value.clone()
        }
    }

    #[derive(Default)]
    pub(crate) struct SemanticText {
        pub(crate) queue: Option<JobQueue<usize, Outcome>>,
        pub(super) analyzed: HashSet<usize>,
        ready: HashMap<usize, (Arc<PageText>, Arc<PageText>, SelectionLayout)>,
        digest: DocumentDigest,
    }

    pub(crate) enum Outcome {
        Analyzed(Arc<PageText>, Arc<PageText>, Box<SelectionLayout>),
        Native(Arc<PageText>),
        Retry,
    }

    pub(crate) fn model_path() -> Option<&'static Path> {
        static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
        PATH.get_or_init(|| std::env::var_os("PDFCRAFT_LAYOUT_MODEL").filter(|p| !p.is_empty()).map(PathBuf::from)).as_deref()
    }

    fn model() -> Option<&'static PpDocLayoutV4> {
        static MODEL: OnceLock<Option<PpDocLayoutV4>> = OnceLock::new();
        MODEL
            .get_or_init(|| {
                let path = model_path()?;
                match PpDocLayoutV4::load(path) {
                    Ok(model) => Some(model),
                    Err(error) => {
                        log::warn!("layout model unavailable: {error}");
                        None
                    }
                }
            })
            .as_ref()
    }

    /// The optional table structure model, named by `PDFCRAFT_TABLE_MODEL`; it reads the layout model's table regions.
    fn table_model() -> Option<&'static TableTransformer> {
        static MODEL: OnceLock<Option<TableTransformer>> = OnceLock::new();
        MODEL
            .get_or_init(|| {
                let path = std::env::var_os("PDFCRAFT_TABLE_MODEL").filter(|p| !p.is_empty())?;
                match TableTransformer::load(Path::new(&path)) {
                    Ok(model) => Some(model),
                    Err(error) => {
                        log::warn!("table model unavailable: {error}");
                        None
                    }
                }
            })
            .as_ref()
    }

    impl SemanticText {
        pub(super) fn invalidate(&mut self, page: Option<usize>) {
            let keep = |p: &usize| page.is_some_and(|page| *p != page);
            self.analyzed.retain(keep);
            self.ready.retain(|p, _| keep(p));
            if let Some(queue) = &self.queue {
                let _ = queue.reprioritize(|p, priority| keep(p).then_some(priority));
            }
        }
    }

    impl DocView {
        /// Analyze visible, native text in a separate worker. A ready layer can only replace the
        /// exact native layer it was derived from, outside pointer gestures and selection use.
        pub(crate) fn want_semantic_text(&mut self, session: &pdfcraft_engine::Session, visible: &[usize], pointer_down: bool) {
            let find_page = self.find.as_ref().and_then(|f| f.matches.current_match()).map(|m| m.page);
            let semantic = &mut self.session.semantic_text;
            let Some(queue) = semantic.queue.as_ref() else { return };
            let _ = queue.reprioritize(|p, priority| visible.contains(p).then_some(priority));
            while let Some(done) = queue.try_recv() {
                match done.result {
                    Outcome::Analyzed(native, text, layout) => {
                        semantic.ready.insert(done.key, (native, text, *layout));
                    }
                    Outcome::Native(native) => {
                        if self.session.texts.get(&done.key).is_some_and(|layer| Arc::ptr_eq(layer, &native)) {
                            semantic.analyzed.insert(done.key);
                        }
                    }
                    Outcome::Retry => {}
                }
            }
            semantic
                .ready
                .retain(|p, (native, _, _)| visible.contains(p) && self.session.texts.get(p).is_some_and(|layer| Arc::ptr_eq(layer, native)));
            let protected = self.session.text.selection.as_ref().map(|s| s.pages());
            let mut promoted = Vec::new();
            if !pointer_down && !self.session.all_text {
                for &page in visible {
                    if find_page == Some(page) || protected.as_ref().is_some_and(|pages| pages.contains(&page)) {
                        continue;
                    }
                    if let Some((_, text, layout)) = semantic.ready.remove(&page) {
                        semantic.analyzed.insert(page);
                        if self.session.selection_layouts.get(&page).is_some_and(|native| !layout.preserves_native_tables(native)) {
                            log::debug!("page {} layout retained its native tables", page + 1);
                            continue;
                        }
                        self.session.texts.insert(page, text);
                        self.session.selection_layouts.insert(page, layout);
                        promoted.push(page);
                    }
                }
            }
            if let Some(doc) = session.get(self.id) {
                let config = session.render_config(self.id).unwrap_or_default();
                for &page in visible {
                    let Some(native) = self.session.texts.get(&page) else { continue };
                    if native.glyphs.is_empty()
                        || native.truncated
                        || semantic.analyzed.contains(&page)
                        || semantic.ready.contains_key(&page)
                        || queue.contains(&page)
                    {
                        continue;
                    }
                    // One flow of plain lines reads alike with the model: no inference for it.
                    if self.session.selection_layouts.get(&page).is_some_and(|layout| !layout.needs_layout_evidence(native)) {
                        semantic.analyzed.insert(page);
                        continue;
                    }
                    let (native, bytes, config) = (native.clone(), doc.display.clone(), config.clone());
                    let digest = semantic.digest.for_document(&bytes);
                    queue.submit(page, Priority::BACKGROUND, move |cancel| {
                        if cancel.is_cancelled() {
                            return Outcome::Retry;
                        }
                        let Some(provider) = model() else { return Outcome::Native(native) };
                        if cancel.is_cancelled() {
                            return Outcome::Retry;
                        }
                        let tables = table_model();
                        let digest = digest.get_or_init(|| pdfcraft_render::vision::document_digest(&bytes));
                        let key = store::key(digest, page, &config, provider.revision(), tables.map(|t| t.revision()));
                        let mut renderer = PageRenderer::new(bytes, config);
                        let vision = match store::read(&key) {
                            Some(vision) => vision,
                            None => {
                                let mut vision = match renderer.analyze_layout(page, provider) {
                                    Ok(vision) => vision,
                                    Err(VisionError::Busy) => return Outcome::Retry,
                                    Err(error) => {
                                        log::debug!("page {} layout: {error}", page + 1);
                                        return Outcome::Native(native);
                                    }
                                };
                                let mut complete = true;
                                if let Some(tables) = tables {
                                    match renderer.analyze_tables(page, &mut vision, tables) {
                                        Err(VisionError::Busy) => return Outcome::Retry,
                                        // The regions and reading order still apply without the grids.
                                        Err(error) => {
                                            complete = false;
                                            log::debug!("page {} tables: {error}", page + 1);
                                        }
                                        Ok(()) => {}
                                    }
                                }
                                if cancel.is_cancelled() {
                                    return Outcome::Retry;
                                }
                                if complete {
                                    store::write(&key, &vision);
                                }
                                vision
                            }
                        };
                        let Ok((text, graph)) = renderer.selection_page(page, Some(&vision)) else { return Outcome::Native(native) };
                        if text.truncated || !native.has_same_glyphs(&text) || !text.preserves_native_reading(&native) {
                            return Outcome::Native(native);
                        }
                        let text = Arc::new(text);
                        let layout = SelectionLayout::from_graph(&text, graph);
                        Outcome::Analyzed(native, text, Box::new(layout))
                    });
                }
            }
            for page in promoted {
                self.refresh_find_page(page);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn page_jobs_share_a_digest_until_the_document_changes() {
            let mut digest = DocumentDigest::default();
            let first = Arc::new(vec![1]);
            let pending = digest.for_document(&first);
            pending.set([1; 32]).unwrap();
            assert!(Arc::ptr_eq(&pending, &digest.for_document(&first.clone())));
            let edited = Arc::new(vec![2]);
            assert!(digest.for_document(&edited).get().is_none());
            assert_eq!(pending.get(), Some(&[1; 32]));
        }
    }
}

#[cfg(all(feature = "layout-model", not(target_arch = "wasm32")))]
pub(super) use semantic::{SemanticText, model_path};

impl DocView {
    /// Pages whose content was cut at the renderer's limits, so part of each is not drawn and
    /// its text is incomplete (#623; for automation; 0-based, in order).
    pub fn cut_pages(&self) -> Vec<usize> {
        self.reports.cut_pages()
    }

    /// Pages that could not be rendered, with the reason (for automation; 0-based pages, in order).
    pub fn page_errors(&self) -> Vec<(usize, String)> {
        self.reports.errors()
    }

    /// Whether a text layer, a background or a page picture is still on its way.
    pub fn render_pending(&self) -> bool {
        self.session.text_queue.as_ref().is_some_and(|queue| queue.counts() != QueueCounts::default())
            || self.session.text_background.pending()
            || self.session.move_background.pending()
            || self.session.placed.iter().any(|p| matches!(p.picture, TextureState::Loading { .. } | TextureState::Missing))
    }

    /// Re-render every page and text layer (the document's appearance changed, e.g. a layer
    /// was toggled). Out-of-date pictures stay on screen until their replacements arrive, so the
    /// view never flashes blank.
    pub fn invalidate_content(&mut self) {
        // Undo, redo and other document-wide changes: a released drawing's preview would be a ghost.
        self.session.comments.settling.clear();
        self.revisions.bump_all();
        self.session.forms.unbaked.clear();
        self.session.texts.clear();
        self.session.selection_layouts.clear();
        self.session.text_failed.clear();
        #[cfg(all(feature = "layout-model", not(target_arch = "wasm32")))]
        self.session.semantic_text.invalidate(None);
        if let Some(queue) = &self.session.text_queue {
            let _dropped = queue.reprioritize(|_, _| None);
        }
        self.reports.clear();
        // Marks a tool waits to make go with the selection: its glyphs may name other text now.
        self.session.clear_selection();
        self.session.marks_waiting = None;
        self.session.all_text = false;
        // A content change is not reader navigation: keep the automatic anchor so the
        // re-extracted layers still follow it, and keep `follow_ended` so a reader who already
        // took over stays in control. `document_changed` clamps `current`; if the view no longer
        // sits where the automatic choice left it, `follow_page` ends it.
        let current = self.current();
        if let Some(f) = self.find.as_mut() {
            f.matches = FindMatches::new(current);
        }
    }

    /// Only `page` changed (a comment was added, edited or removed): re-render that page and
    /// re-read its text, keep everything else.
    pub fn page_changed(&mut self, page: usize) {
        self.revisions.bump(page);
        self.session.texts.remove(&page);
        self.session.selection_layouts.remove(&page);
        self.session.text_failed.remove(&page);
        #[cfg(all(feature = "layout-model", not(target_arch = "wasm32")))]
        self.session.semantic_text.invalidate(Some(page));
        if let Some(queue) = &self.session.text_queue {
            let _dropped = queue.reprioritize(|key, priority| (*key != page).then_some(priority));
        }
        self.reports.forget(page);
        // The page's old warnings are gone, so a reader's dismissal of them no longer covers the
        // page: a warning found after the edit must be named, not stay hidden (#4340 review).
        self.warn_notice_dismissed.remove(&page);
        if self.session.text.selection.as_ref().is_some_and(|s| s.pages().contains(&page)) {
            // With the marks a tool waits to make on it (#5017 review).
            self.session.clear_selection();
            self.session.marks_waiting = None;
        }
    }

    /// Finds the addresses written as plain text on `page` (#4207): once per text layer, and only
    /// once the page's text is known. The addresses of text layers that were dropped or replaced
    /// are forgotten.
    pub(crate) fn refresh_text_links(&mut self, page: usize) {
        let texts = &self.session.texts;
        self.session.text_links.retain(|p, (t, _)| texts.get(p).is_some_and(|current| Arc::ptr_eq(current, t)));
        if self.session.text_links.contains_key(&page) {
            return;
        }
        if let Some(text) = self.session.texts.get(&page).cloned() {
            let found: Arc<[TextLink]> = pdfcraft_engine::text_links::find_text_links(&text).into();
            self.session.text_links.insert(page, (text, found));
        }
    }

    /// Whether `page`'s text layer has arrived from the renderer. Selecting text, the I-beam and
    /// find matches on a page all wait for it (tests and automation).
    pub fn has_page_text(&self, page: usize) -> bool {
        self.session.texts.contains_key(&page)
    }

    /// The text-layer step of a pass: takes the layers the jobs have finished (every result is for the current
    /// content: a change drops the jobs it outdates, so their results are never delivered), then asks for the ones the
    /// pass needs: the `visible` pages first, then `rest` in the order given (the selection's pages, and while a search
    /// runs every page from the current one on). Pages whose layer is held, failed or already on its way are not asked
    /// again, so calling it every pass submits nothing new. The queue's own wake asks for the pass a result needs.
    pub(crate) fn want_text(&mut self, session: &pdfcraft_engine::Session, visible: &[usize], rest: &[usize]) {
        while let Some(done) = self.session.text_queue.as_ref().and_then(|queue| queue.try_recv()) {
            let page = done.key;
            let outcome = done.result;
            // Whether drawn or read for its text, a page cut at the limits is named (#623).
            if outcome.cut {
                self.reports.cut(page);
            }
            match outcome.text {
                Some(t) => {
                    self.session.texts.insert(page, t);
                    if let Some(layout) = outcome.layout {
                        self.session.selection_layouts.insert(page, layout);
                    }
                    self.refresh_find_page(page);
                }
                None => {
                    log::warn!("page {} text: {}", page + 1, outcome.error.unwrap_or_default());
                    self.session.text_failed.insert(page);
                    if let Some(f) = self.find.as_mut() {
                        f.matches.set_page(page, Vec::new());
                    }
                }
            }
        }
        self.retain_text_layers(visible);
        let Some(doc) = session.get(self.id) else { return };
        let Some(queue) = self.session.text_queue.as_ref() else { return };
        let config = session.render_config(self.id).unwrap_or_default();
        let ranked = visible.iter().map(|p| (*p, Priority::VISIBLE)).chain(rest.iter().map(|p| (*p, Priority::BACKGROUND)));
        for (page, priority) in ranked {
            if page >= self.page_count || self.session.texts.contains_key(&page) || self.session.text_failed.contains(&page) || queue.contains(&page)
            {
                continue;
            }
            let (bytes, config) = (doc.display.clone(), config.clone());
            queue.submit(page, priority, move |cancel| {
                if cancel.is_cancelled() {
                    return TextOutcome::default();
                }
                let mut renderer = pdfcraft_render::PageRenderer::new(bytes, config);
                match renderer.selection_page(page, None) {
                    Ok((text, graph)) => TextOutcome {
                        cut: text.truncated,
                        layout: Some(SelectionLayout::from_graph(&text, graph)),
                        text: Some(Arc::new(text)),
                        error: None,
                    },
                    Err(error) => TextOutcome { error: Some(error), ..TextOutcome::default() },
                }
            });
        }
    }

    /// Drop text layers nothing can still need. Keep visible, selected and matched pages plus
    /// the nearest prefetch window; evicted pages re-extract on revisit. (Count window only: unlike
    /// pictures there is no byte budget here.) While a search is active keep everything:
    /// demand still wants every page, so evicting would re-request evicted pages each
    /// pass and churn the workers. Failures are never evicted either: they cost nothing
    /// to remember, and evicting one would re-request and re-fail it every pass.
    fn retain_text_layers(&mut self, visible: &[usize]) {
        if self.session.texts.len() <= MAX_CACHED_TEXT_PAGES {
            return;
        }
        if self.find.as_ref().is_some_and(|f| !f.case_query.trim().is_empty()) {
            return;
        }
        let mut keep: HashSet<usize> = visible.iter().copied().collect();
        if let Some(s) = self.session.text.selection.as_ref() {
            keep.extend(s.pages());
        }
        if let Some(f) = self.find.as_ref() {
            keep.extend(f.matches.matches().iter().map(|m| m.page));
        }
        let mut rest: Vec<usize> = self.session.texts.keys().filter(|p| !keep.contains(*p)).copied().collect();
        let current = self.current();
        rest.sort_by_key(|p| p.abs_diff(current));
        keep.extend(rest.into_iter().take(MAX_CACHED_TEXT_PAGES));
        self.session.texts.retain(|p, _| keep.contains(p));
        self.session.selection_layouts.retain(|p, _| keep.contains(p));
        #[cfg(all(feature = "layout-model", not(target_arch = "wasm32")))]
        self.session.semantic_text.analyzed.retain(|p| keep.contains(p));
    }

    /// Device scale of a page raster: exactly the device scale, as a raster at any other scale is
    /// resampled on screen, which blurs every line and glyph (#260).
    pub(super) fn render_scale(&self, ppp: f32) -> f32 {
        self.view.zoom as f32 * PT * ppp
    }
}

/// A rendered raster as texture data. Its words are premultiplied RGBA bytes, exactly
/// `Color32`s, so the renderer's buffer becomes the image without a copy on the UI thread.
pub(crate) fn texture_image(size: [usize; 2], pixels: pdfcraft_render::Pixels) -> egui::ColorImage {
    match bytemuck::allocation::try_cast_vec::<u32, Color32>(pixels.into_words()) {
        Ok(px) if px.len() == size[0].saturating_mul(size[1]) => egui::ColorImage::new(size, px),
        Ok(px) => egui::ColorImage::from_rgba_premultiplied(size, bytemuck::cast_slice(&px)),
        Err((_, words)) => egui::ColorImage::from_rgba_premultiplied(size, bytemuck::cast_slice(&words)),
    }
}

/// A luminance preview for a monochrome print. `Color32` stores premultiplied pixels, so a
/// non-opaque colour's alpha is restored after multiplying the unmultiplied RGB by its
/// luminance. This uses the display gamma-space weights users expect in editors/print dialogs,
/// not the linear-light coefficients of a colour-managed render.
pub(super) fn grayscale(mut img: egui::ColorImage) -> egui::ColorImage {
    for c in img.pixels.iter_mut() {
        let a = c.a();
        let luminance = f32::from(c.r()) * 0.299_f32 + f32::from(c.g()) * 0.587_f32 + f32::from(c.b()) * 0.114_f32;
        let gray = if a == 0 || a == 255 {
            luminance.round() as u8
        } else {
            // Unmultiply first, so translucent content keeps its paper-relative luminance.
            let f = f32::from(a) / 255.0;
            let un = [f32::from(c.r()) / f, f32::from(c.g()) / f, f32::from(c.b()) / f];
            let l = un[0] * 0.299_f32 + un[1] * 0.587_f32 + un[2] * 0.114_f32;
            (f * l).round() as u8
        };
        *c = Color32::from_rgba_premultiplied(gray, gray, gray, a);
    }
    img
}
