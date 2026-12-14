// PLAN: `craft::text::find::FindMatches` needs the facade's `text` feature and craft-text's `find` feature in the app's Cargo.toml (pdf-hub-w1 owns the manifest); every other error here is a `DocView` field (`view`, `placed`, `revisions`, `reports`, `text_queue`, `text`) that pdf-canvas-w8's `DocView` hunk adds
use craft::host::queue::{Priority, QueueCounts};
use craft::text::find::FindMatches;
use craft::ui::primitives::textures::TextureState;

use super::{Arc, Color32, DocView, HashSet, PT, PageText, RenderRequest, RequestKind, TextLink};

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

    /// Re-render every page and text layer (the document's appearance changed, e.g. a layer
    /// was toggled). Out-of-date pictures stay on screen until their replacements arrive, so the
    /// view never flashes blank.
    pub fn invalidate_content(&mut self) {
        // Undo, redo and other document-wide changes: a released drawing's preview would be a ghost.
        self.session.comments.settling.clear();
        self.revisions.bump_all();
        self.session.forms.unbaked.clear();
        self.session.texts.clear();
        self.session.text_failed.clear();
        if let Some(queue) = &self.session.text_queue {
            let _dropped = queue.reprioritize(|_, _| None);
        }
        self.reports.clear();
        // Marks a tool waits to make go with the selection: its glyphs may name other text now.
        self.session.text.selection = None;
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
        self.session.text_failed.remove(&page);
        if let Some(queue) = &self.session.text_queue {
            let _dropped = queue.reprioritize(|key, priority| (*key != page).then_some(priority));
        }
        self.reports.forget(page);
        // The page's old warnings are gone, so a reader's dismissal of them no longer covers the
        // page: a warning found after the edit must be named, not stay hidden (#4340 review).
        self.warn_notice_dismissed.remove(&page);
        if self.session.text.selection.as_ref().is_some_and(|s| s.pages().contains(&page)) {
            // With the marks a tool waits to make on it (#5017 review).
            self.session.text.selection = None;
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
                let out = renderer.render(RenderRequest { page, kind: RequestKind::Text, scale: 1.0, ..Default::default() });
                TextOutcome { cut: out.warnings.contains(&pdfcraft_render::RenderWarning::ContentTruncated), text: out.text, error: out.error }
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

/// Page appearance preset applied to rendered document pages on screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PageAppearance {
    /// Original.
    #[default]
    Original,
    /// Warm Paper.
    WarmPaper,
    /// Warm Paper Contrast.
    WarmPaperContrast,
    /// Warm Paper Dark.
    WarmPaperDark,
    /// E-Ink.
    EInk,
    /// E-Ink Dark.
    EInkDark,
    /// Twilight.
    Twilight,
    /// Night Contrast.
    NightContrast,
    /// Console.
    Console,
    /// Sepia.
    Sepia,
    /// Rose Pine.
    RosePine,
    /// Rose Dawn.
    RoseDawn,
    /// Amber CRT.
    AmberCrt,
    /// Solarized Dark.
    SolarizedDark,
    /// Gruvbox.
    Gruvbox,
    /// Nord.
    Nord,
    /// Sage Paper.
    SagePaper,
    /// Blueprint.
    Blueprint,
}

struct AppearancePreset {
    name: &'static str,
    command_id: &'static str,
    palette: Option<([u8; 3], [u8; 3])>,
}

impl PageAppearance {
    /// All page appearances in menu order.
    pub const ALL: &[Self] = &[
        Self::Original,
        Self::WarmPaper,
        Self::WarmPaperContrast,
        Self::WarmPaperDark,
        Self::EInk,
        Self::EInkDark,
        Self::Twilight,
        Self::NightContrast,
        Self::Console,
        Self::Sepia,
        Self::RosePine,
        Self::RoseDawn,
        Self::AmberCrt,
        Self::SolarizedDark,
        Self::Gruvbox,
        Self::Nord,
        Self::SagePaper,
        Self::Blueprint,
    ];

    fn preset(self) -> AppearancePreset {
        match self {
            Self::Original => AppearancePreset { name: "original", command_id: "view.page_appearance.original", palette: None },
            Self::WarmPaper => AppearancePreset {
                name: "warm-paper",
                command_id: "view.page_appearance.warm_paper",
                palette: Some(([0x21, 0x21, 0x25], [0xE8, 0xE0, 0xCE])),
            },
            Self::WarmPaperContrast => AppearancePreset {
                name: "warm-paper-contrast",
                command_id: "view.page_appearance.warm_paper_contrast",
                palette: Some(([0x00, 0x00, 0x00], [0xE8, 0xE0, 0xCE])),
            },
            Self::WarmPaperDark => AppearancePreset {
                name: "warm-paper-dark",
                command_id: "view.page_appearance.warm_paper_dark",
                palette: Some(([0xE8, 0xE0, 0xCE], [0x21, 0x21, 0x25])),
            },
            Self::EInk => {
                AppearancePreset { name: "e-ink", command_id: "view.page_appearance.e_ink", palette: Some(([0x20, 0x20, 0x20], [0xF2, 0xF2, 0xED])) }
            }
            Self::EInkDark => AppearancePreset {
                name: "e-ink-dark",
                command_id: "view.page_appearance.e_ink_dark",
                palette: Some(([0xF2, 0xF2, 0xED], [0x20, 0x20, 0x20])),
            },
            Self::Twilight => AppearancePreset {
                name: "twilight",
                command_id: "view.page_appearance.twilight",
                palette: Some(([0xA7, 0xB5, 0xC4], [0x2B, 0x2B, 0x2B])),
            },
            Self::NightContrast => AppearancePreset {
                name: "night-contrast",
                command_id: "view.page_appearance.night_contrast",
                palette: Some(([0xFF, 0xFF, 0xFF], [0x00, 0x00, 0x00])),
            },
            Self::Console => AppearancePreset {
                name: "console",
                command_id: "view.page_appearance.console",
                palette: Some(([0x00, 0x80, 0x00], [0x00, 0x00, 0x00])),
            },
            Self::Sepia => {
                AppearancePreset { name: "sepia", command_id: "view.page_appearance.sepia", palette: Some(([0x64, 0x4D, 0x32], [0xF0, 0xDE, 0xC7])) }
            }
            Self::RosePine => AppearancePreset {
                name: "rose-pine",
                command_id: "view.page_appearance.rose_pine",
                palette: Some(([0xE0, 0xDE, 0xF4], [0x19, 0x17, 0x24])),
            },
            Self::RoseDawn => AppearancePreset {
                name: "rose-dawn",
                command_id: "view.page_appearance.rose_dawn",
                palette: Some(([0x57, 0x52, 0x79], [0xFA, 0xF4, 0xED])),
            },
            Self::AmberCrt => AppearancePreset {
                name: "amber-crt",
                command_id: "view.page_appearance.amber_crt",
                palette: Some(([0xFF, 0xB0, 0x00], [0x1A, 0x12, 0x00])),
            },
            Self::SolarizedDark => AppearancePreset {
                name: "solarized-dark",
                command_id: "view.page_appearance.solarized_dark",
                palette: Some(([0x83, 0x94, 0x96], [0x00, 0x2B, 0x36])),
            },
            Self::Gruvbox => AppearancePreset {
                name: "gruvbox",
                command_id: "view.page_appearance.gruvbox",
                palette: Some(([0xEB, 0xDB, 0xB2], [0x28, 0x28, 0x28])),
            },
            Self::Nord => {
                AppearancePreset { name: "nord", command_id: "view.page_appearance.nord", palette: Some(([0xEC, 0xEF, 0xF4], [0x2E, 0x34, 0x40])) }
            }
            Self::SagePaper => AppearancePreset {
                name: "sage-paper",
                command_id: "view.page_appearance.sage_paper",
                palette: Some(([0x4E, 0x5A, 0x46], [0xE6, 0xEA, 0xD9])),
            },
            Self::Blueprint => AppearancePreset {
                name: "blueprint",
                command_id: "view.page_appearance.blueprint",
                palette: Some(([0xD6, 0xE8, 0xFF], [0x10, 0x2A, 0x43])),
            },
        }
    }

    /// Stable identifier used in settings and the control channel.
    pub fn name(self) -> &'static str {
        self.preset().name
    }

    /// Parses a preset name (case-insensitive); returns `None` for unknown values.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|preset| preset.name().eq_ignore_ascii_case(s.trim()))
    }

    /// Registered command that selects this appearance.
    pub fn command_id(self) -> &'static str {
        self.preset().command_id
    }

    /// Finds the appearance selected by a registered command.
    pub fn from_command_id(id: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|preset| preset.command_id() == id)
    }

    /// Two-tone `(foreground, background)` RGB palette for luminance mapping, or `None` for `Original`.
    pub fn palette(self) -> Option<([u8; 3], [u8; 3])> {
        self.preset().palette
    }

    /// Paper backdrop colour for unrendered/loading pages, or `None` for `Original`.
    pub fn paper_color(self) -> Option<Color32> {
        self.palette().map(|(_, [r, g, b])| Color32::from_rgb(r, g, b))
    }
}

/// Applies `appearance` to a rendered page `ColorImage`.
pub(super) fn apply_appearance(img: egui::ColorImage, appearance: PageAppearance) -> egui::ColorImage {
    match appearance.palette() {
        Some((fg, bg)) => map_luminance(img, fg, bg),
        None => img,
    }
}

/// Remaps pixel luminance linearly from `fg` (black) to `bg` (white), preserving alpha and detail.
pub(super) fn map_luminance(mut img: egui::ColorImage, fg: [u8; 3], bg: [u8; 3]) -> egui::ColorImage {
    let fg = [f32::from(fg[0]), f32::from(fg[1]), f32::from(fg[2])];
    let bg = [f32::from(bg[0]), f32::from(bg[1]), f32::from(bg[2])];
    for c in img.pixels.iter_mut() {
        let a = c.a();
        if a == 0 {
            continue;
        }
        let t = if a == 255 {
            (f32::from(c.r()) * 0.299_f32 + f32::from(c.g()) * 0.587_f32 + f32::from(c.b()) * 0.114_f32) / 255.0
        } else {
            // Unmultiply first, so translucent content keeps its paper-relative luminance.
            let f = f32::from(a) / 255.0;
            let un = [f32::from(c.r()) / f, f32::from(c.g()) / f, f32::from(c.b()) / f];
            ((un[0] * 0.299_f32 + un[1] * 0.587_f32 + un[2] * 0.114_f32) / 255.0).clamp(0.0, 1.0)
        };
        let mapped = [fg[0] + t * (bg[0] - fg[0]), fg[1] + t * (bg[1] - fg[1]), fg[2] + t * (bg[2] - fg[2])];
        let (r, g, b) = if a == 255 {
            (mapped[0].round() as u8, mapped[1].round() as u8, mapped[2].round() as u8)
        } else {
            let f = f32::from(a) / 255.0;
            ((mapped[0] * f).round() as u8, (mapped[1] * f).round() as u8, (mapped[2] * f).round() as u8)
        };
        *c = Color32::from_rgba_premultiplied(r, g, b, a);
    }
    img
}
