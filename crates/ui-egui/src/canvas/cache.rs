// PLAN: `craft::text::find::FindMatches` needs the facade's `text` feature and craft-text's `find` feature in the app's Cargo.toml (pdf-hub-w1 owns the manifest); every other error here is a `DocView` field (`view`, `placed`, `revisions`, `reports`, `text_queue`, `text`) that pdf-canvas-w8's `DocView` hunk adds
use craft::host::queue::{Priority, QueueCounts};
use craft::pages::ui::{TextSelection, TextSpan as FwSpan};
use craft::text::find::FindMatches;
use craft::ui::primitives::textures::TextureState;
use pdfcraft_render::{PageRenderer, RenderConfig, RenderedPage};
use std::sync::{Mutex, PoisonError};

use super::{Arc, Color32, DocView, HashSet, PT, PageText, RenderRequest, RequestKind, TextLink};

/// At most this many text layers are cached beyond visible, selected and matched pages.
/// Text layers are glyph structs, far smaller than rasters.
pub(super) const MAX_CACHED_TEXT_PAGES: usize = 24;

/// Pages whose raster would exceed this many device pixels on a side are drawn in tiles.
pub(crate) const TILE_THRESHOLD: f32 = 4096.0;

/// Longest side of the backdrop drawn under tiles, and of a live page preview (signature drag).
pub(crate) const BASE_SIDE: f32 = 2048.0;

/// The renderer a view's inline text reads share (the web reads a layer per pass on the UI thread), so a page's read
/// does not parse the whole document again. It is made again when the document's bytes or the view's render settings
/// differ from the ones it was made with.
#[derive(Clone, Default)]
pub(crate) struct InlineTextRenderer(Arc<Mutex<Option<OpenDocument>>>);

/// A renderer with the bytes and settings it was made with.
struct OpenDocument {
    bytes: Arc<Vec<u8>>,
    config: RenderConfig,
    renderer: PageRenderer,
}

impl InlineTextRenderer {
    fn render(&self, bytes: Arc<Vec<u8>>, config: RenderConfig, request: RenderRequest) -> RenderedPage {
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.as_ref().is_some_and(|open| !Arc::ptr_eq(&open.bytes, &bytes) || open.config != config) {
            // Let the outdated document go before opening the current one.
            *slot = None;
        }
        let open =
            slot.get_or_insert_with(|| OpenDocument { bytes: bytes.clone(), config: config.clone(), renderer: PageRenderer::new(bytes, config) });
        open.renderer.render(request)
    }
}

/// What a text-layer job found: the layer, or why there is none.
#[derive(Default)]
pub(crate) struct TextOutcome {
    text: Option<Arc<PageText>>,
    error: Option<String>,
    cut: bool,
}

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

    /// `page`'s text may have changed without the document changing (an animation turned a
    /// frame): drop its text layer, links and queued read so it is read again, keeping the text
    /// selection and the marks waiting on it, which the next read answers for.
    pub fn page_text_changed(&mut self, page: usize) {
        if self.session.text.selection.as_ref().is_some_and(|s| s.pages().contains(&page))
            && let Some(old) = self.session.texts.get(&page)
        {
            self.selection_before_reread.insert(page, old.clone());
        }
        self.revisions.bump(page);
        self.session.texts.remove(&page);
        self.session.text_failed.remove(&page);
        self.session.text_links.retain(|p, _| *p != page);
        if let Some(queue) = &self.session.text_queue {
            let _dropped = queue.reprioritize(|key, priority| (*key != page).then_some(priority));
        }
        self.reports.forget(page);
        // The page's old warnings are gone, so a reader's dismissal of them no longer covers the
        // page: a warning found after the edit must be named, not stay hidden (#4340 review).
        self.warn_notice_dismissed.remove(&page);
    }

    /// Every page's text may have changed without the document changing (an animation turned
    /// layers): drop the text layers, links, queued reads and find matches so they are read again,
    /// keeping the text selection and the marks waiting on it.
    pub fn text_changed(&mut self) {
        if let Some(sel) = self.session.text.selection {
            for page in sel.pages() {
                if let Some(old) = self.session.texts.get(&page) {
                    self.selection_before_reread.insert(page, old.clone());
                }
            }
        }
        // Undo, redo and other document-wide changes: a released drawing's preview would be a ghost.
        self.session.comments.settling.clear();
        self.revisions.bump_all();
        self.session.forms.unbaked.clear();
        self.session.texts.clear();
        self.session.text_failed.clear();
        self.session.text_links.clear();
        if let Some(queue) = &self.session.text_queue {
            let _dropped = queue.reprioritize(|_, _| None);
        }
        self.reports.clear();
        // A content change is not reader navigation: keep the automatic anchor so the
        // re-extracted layers still follow it, and keep `follow_ended` so a reader who already
        // took over stays in control. `document_changed` clamps `current`; if the view no longer
        // sits where the automatic choice left it, `follow_page` ends it.
        let current = self.current();
        if let Some(f) = self.find.as_mut() {
            f.matches = FindMatches::new(current);
        }
    }

    /// Re-render every page and text layer (the document's appearance changed, e.g. a layer
    /// was toggled). Out-of-date pictures stay on screen until their replacements arrive, so the
    /// view never flashes blank.
    pub fn invalidate_content(&mut self) {
        self.text_changed();
        // Marks a tool waits to make go with the selection: its glyphs may name other text now.
        self.session.text.selection = None;
        self.session.marks_waiting = None;
        self.session.all_text = false;
        self.selection_before_reread.clear();
    }

    /// Only `page` changed (a comment was added, edited or removed): re-render that page and
    /// re-read its text, keep everything else.
    pub fn page_changed(&mut self, page: usize) {
        self.page_text_changed(page);
        if self.session.text.selection.as_ref().is_some_and(|s| s.pages().contains(&page)) {
            // With the marks a tool waits to make on it (#5017 review).
            self.session.text.selection = None;
            self.session.marks_waiting = None;
            self.selection_before_reread.clear();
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

    /// Install completed layers and update their Find matches.
    fn drain_text_results(&mut self) {
        while let Some(done) = self.session.text_queue.as_ref().and_then(|queue| queue.try_recv()) {
            let page = done.key;
            let outcome = done.result;
            // Whether drawn or read for its text, a page cut at the limits is named (#623).
            if outcome.cut {
                self.reports.cut(page);
            }
            match outcome.text {
                Some(t) => {
                    if let Some(old) = self.selection_before_reread.remove(&page) {
                        self.reconcile_kept_selection(page, &old, &t);
                    }
                    self.session.texts.insert(page, t);
                    self.refresh_find_page(page);
                }
                None => {
                    self.selection_before_reread.remove(&page);
                    if self.session.text.selection.as_ref().is_some_and(|s| s.pages().contains(&page)) {
                        self.session.text.selection = None;
                        self.session.marks_waiting = None;
                    }
                    log::warn!("page {} text: {}", page + 1, outcome.error.unwrap_or_default());
                    self.session.text_failed.insert(page);
                    if let Some(f) = self.find.as_mut() {
                        f.matches.set_page(page, Vec::new());
                    }
                }
            }
        }
    }

    /// A page's text layer arrived after a timer's text-only re-read kept the selection. A
    /// whole-page Select All on `page` grows to the new layer's eligible glyphs; any other
    /// selection stays only while the glyphs from the start of the page up to its last selected
    /// glyph are unchanged: otherwise the stored positions would name other words, and a mark
    /// waiting on the selection would be applied to them.
    fn reconcile_kept_selection(&mut self, page: usize, old: &PageText, new: &PageText) {
        let Some(sel) = self.session.text.selection else { return };
        if !sel.pages().contains(&page) {
            return;
        }
        let height = self.page_sizes.get(page).map_or(0.0, |s| s.1);
        let bottom = crate::canvas::selection_bottom(height, self.session.selection_footer_percent);
        let eligible = |t: &PageText| {
            let (mut first, mut last) = (None, None);
            for (i, g) in t.glyphs.iter().enumerate() {
                if g.above(bottom) {
                    first.get_or_insert(i);
                    last = Some(i);
                }
            }
            first.zip(last)
        };
        // Select All of one page: a run over every eligible glyph of the page.
        if let FwSpan::Run { anchor, head, head_page, .. } = sel.span
            && sel.page == page
            && head_page == page
            && eligible(old).is_some_and(|(f, l)| (anchor, head) == (f, l))
        {
            match eligible(new) {
                Some((f, l)) => self.session.text.selection = Some(TextSelection::new(page, FwSpan::run(f, page, l))),
                None => {
                    self.session.text.selection = None;
                    self.session.marks_waiting = None;
                }
            }
            return;
        }
        // The last glyph on `page` the selection covers (inclusive).
        let needed = match sel.span {
            FwSpan::Run { anchor, head, head_page, .. } => {
                let a = (sel.page, anchor);
                let h = (head_page, head);
                let (first, last) = if a <= h { (a, h) } else { (h, a) };
                if !(first.0..=last.0).contains(&page) {
                    return;
                }
                if first.0 == last.0 || page == last.0 { last.1 } else { usize::MAX }
            }
            _ if sel.page == page => usize::MAX,
            _ => return,
        };
        let last_needed = if needed == usize::MAX { old.glyphs.len().saturating_sub(1) } else { needed };
        let same = !old.glyphs.is_empty()
            && last_needed < new.glyphs.len()
            && (0..=last_needed).all(|i| {
                let (a, b) = (&old.glyphs[i], &new.glyphs[i]);
                a.text == b.text && a.rect == b.rect && a.direction == b.direction
            });
        if !same {
            self.session.text.selection = None;
            self.session.marks_waiting = None;
            self.session.all_text = false;
        }
    }

    /// The text-layer step of a pass: takes the layers the jobs have finished (every result is for the current
    /// content: a change drops the jobs it outdates, so their results are never delivered), then asks for the ones the
    /// pass needs: the `visible` pages first, then `rest` in the order given (the selection's pages, and while a search
    /// runs every page from the current one on). Pages whose layer is held, failed or already on its way are not asked
    /// again, so calling it every pass submits nothing new. The queue's own wake asks for the pass a result needs.
    ///
    /// With `run_inline` (the web, whose queue has no lanes) the pass reads one layer itself instead: it asks for the
    /// first page the demand still lacks, nothing behind it, so a page scrolled into view goes before a search's older
    /// demand; reads it on the calling thread with the view's [`InlineTextRenderer`]; and installs it before returning,
    /// so an edit later in the pass drops it like any held layer. The read's wake asks for the next pass while demand
    /// is left. Without it the pages go to the queue's lanes, as many as the pass asks for.
    pub(super) fn want_text(&mut self, session: &pdfcraft_engine::Session, visible: &[usize], rest: &[usize], run_inline: bool) {
        self.drain_text_results();
        self.retain_text_layers(visible);
        let Some(doc) = session.get(self.id) else { return };
        let Some(queue) = self.session.text_queue.as_ref() else { return };
        let config = session.render_config(self.id).unwrap_or_default();
        // A lane's job opens the document for its page; inline reads share the view's renderer.
        let shared = run_inline.then(|| self.session.text_renderer.clone());
        let ranked = visible.iter().map(|p| (*p, Priority::VISIBLE)).chain(rest.iter().map(|p| (*p, Priority::BACKGROUND)));
        for (page, priority) in ranked {
            if page >= self.page_count || self.session.texts.contains_key(&page) || self.session.text_failed.contains(&page) || queue.contains(&page)
            {
                continue;
            }
            let (bytes, config, shared) = (doc.display.clone(), config.clone(), shared.clone());
            queue.submit(page, priority, move |cancel| {
                if cancel.is_cancelled() {
                    return TextOutcome::default();
                }
                let request = RenderRequest { page, kind: RequestKind::Text, scale: 1.0, ..Default::default() };
                let out = match shared {
                    Some(shared) => shared.render(bytes, config, request),
                    None => pdfcraft_render::PageRenderer::new(bytes, config).render(request),
                };
                TextOutcome { cut: out.warnings.contains(&pdfcraft_render::RenderWarning::ContentTruncated), text: out.text, error: out.error }
            });
            // No lane will pick up a second web request. Let fresh visible demand lead next pass.
            if run_inline {
                break;
            }
        }
        // The inline result wakes the next pass. Install it now so a later edit can invalidate it.
        if run_inline {
            queue.run_inline(1);
            self.drain_text_results();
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
