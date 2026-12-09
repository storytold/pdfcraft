//! Read-only PDF previews on COS clones: inline paragraph drafts, textless editing backgrounds,
//! and the page beneath a dragged added item or the marks an Update replaces.

use std::sync::Arc;

use pdfcraft_render::{PageRenderer, RenderConfig, RenderPool, RenderRequest, RenderedPage};

use crate::{Document, guard};

pub struct TextEditPreview {
    page: usize,
    bytes: Arc<Vec<u8>>,
    config: RenderConfig,
}

impl TextEditPreview {
    pub fn renderer(&self) -> RenderPool {
        RenderPool::new(self.bytes.clone(), 1, self.config.clone())
    }

    pub fn render_background(&self, scale: f32) -> Result<RenderedPage, String> {
        render_one(&self.bytes, &self.config, self.page, scale)
    }
}

/// A document's pages without its marks of one kind ([`Document::without_marks`]).
pub struct UnmarkedPages {
    bytes: Arc<Vec<u8>>,
    config: RenderConfig,
    /// Parsed on the first [`Self::render_page`], once (a copy that can't be parsed isn't tried
    /// again), and kept: parsing costs about as much as reading the document.
    parsed: Option<PageRenderer>,
    /// How many times it was parsed.
    #[cfg(test)]
    builds: u64,
}

impl UnmarkedPages {
    pub fn renderer(&self) -> RenderPool {
        RenderPool::new(self.bytes.clone(), 1, self.config.clone())
    }

    /// `page` at `scale`, on this thread.
    pub fn render_page(&mut self, page: usize, scale: f32) -> Result<RenderedPage, String> {
        if !scale.is_finite() || scale <= 0.0 {
            return Err("preview scale must be finite and positive".into());
        }
        if self.parsed.is_none() {
            self.parsed = Some(PageRenderer::new(self.bytes.clone(), self.config.clone()));
            #[cfg(test)]
            {
                self.builds += 1;
            }
        }
        let Some(renderer) = self.parsed.as_mut() else { return Err("the document could not be parsed".into()) };
        let out = guard(|| renderer.render(RenderRequest { page, scale, ..Default::default() }));
        let out = match out {
            Ok(out) => out,
            Err(e) => {
                // A panic may have left it half-way: parse afresh next time.
                self.parsed = None;
                return Err(e);
            }
        };
        if let Some(e) = &out.error {
            return Err(e.clone());
        }
        Ok(out)
    }

    /// How many times [`Self::render_page`] has parsed the document.
    #[cfg(test)]
    pub(crate) fn parser_builds(&self) -> u64 {
        self.builds
    }
}

/// `page` of `bytes` at `scale`, on this thread.
fn render_one(bytes: &Arc<Vec<u8>>, config: &RenderConfig, page: usize, scale: f32) -> Result<RenderedPage, String> {
    if !scale.is_finite() || scale <= 0.0 {
        return Err("preview scale must be finite and positive".into());
    }
    guard(|| {
        let mut renderer = PageRenderer::new(bytes.clone(), config.clone());
        let out = renderer.render(RenderRequest { page, scale, ..Default::default() });
        if let Some(e) = &out.error {
            return Err(e.clone());
        }
        Ok(out)
    })?
}

impl Document {
    /// Background for retyping an added text item, without changing its saved content.
    pub fn added_text_preview(&self, page: usize, index: usize) -> Result<TextEditPreview, String> {
        guard(|| {
            if !self.added().iter().filter(|a| a.page == page).nth(index).is_some_and(|a| matches!(a.content, crate::AddedContent::Text(_))) {
                return Err("the selected added item is not text".into());
            }
            let editor = self.editor.as_ref().ok_or("the document can't be read")?;
            let mut cos = editor.cos.clone();
            pdfcraft_edit::delete_content(&mut cos, page, index).map_err(|e| e.to_string())?;
            let bytes = Arc::new(pdfcraft_cos::write_incremental(&cos, &pdfcraft_cos::SaveOptions::default()).map_err(|e| e.to_string())?);
            Ok(TextEditPreview { page, bytes, config: self.config.clone() })
        })?
    }

    /// Measure a draft without changing bytes, dirty state, or undo history.
    pub fn text_edit_layout(
        &self,
        page: usize,
        block: usize,
        text: &str,
        style: &pdfcraft_edit::BlockStyle,
    ) -> Result<pdfcraft_edit::text::TextEditLayout, String> {
        guard(|| {
            let editor = self.editor.as_ref().ok_or("the document can't be read")?;
            // Measure the rewrite Apply makes, as the draft preview draws it: an OCR paragraph's
            // scan cover, ink and changed words only. A draft Apply leaves as it is keeps its input.
            let edit = crate::Edit::EditTextBlock { page, block, text: text.to_owned(), style: style.clone() };
            let prepared = crate::session::prepare_ocr_text_edit(editor, &self.info, edit);
            let style = match &prepared {
                Some(crate::Edit::EditTextBlock { style, .. }) => style,
                _ => style,
            };
            pdfcraft_edit::text::text_edit_layout(&editor.cos, page, block, text, style).map_err(|e| e.to_string())
        })?
    }

    /// Embedded source faces for a text editor, bounded and validated as sfnt programs.
    /// This is read-only; no source font is installed or exported.
    pub fn text_editor_fonts(&self, page: usize) -> Vec<pdfcraft_edit::text::TextEditorFont> {
        self.editor.as_ref().and_then(|e| pdfcraft_edit::text::text_editor_fonts(&e.cos, page).ok()).unwrap_or_default()
    }

    /// Render a paragraph draft with the same PDF fonts and rewrite as Apply, on a copy.
    /// The live document, its dirty state and undo history are untouched.
    pub fn text_edit_draft_preview(
        &self,
        page: usize,
        block: usize,
        text: &str,
        style: &pdfcraft_edit::BlockStyle,
    ) -> Result<TextEditPreview, String> {
        guard(|| {
            let editor = self.editor.as_ref().ok_or("the document can't be read")?;
            let mut cos = editor.cos.clone();
            // An unchanged paragraph is the page as it is: `text_edit_layout` reports its source
            // geometry, which a rewrite would not keep exactly (it drops the source's TJ spacing).
            let unchanged = *style == pdfcraft_edit::BlockStyle::default()
                && editor.text_blocks(page).ok().is_some_and(|blocks| blocks.get(block).is_some_and(|b| b.editor_text == text));
            // The same scan cover, ink and changed-words rewrite Apply makes of an OCR paragraph.
            let edit = crate::Edit::EditTextBlock { page, block, text: text.to_owned(), style: style.clone() };
            if !unchanged
                && let Some(crate::Edit::EditTextBlock { text, style, .. }) = crate::session::prepare_ocr_text_edit(editor, &self.info, edit)
            {
                pdfcraft_edit::rewrite_block(&mut cos, page, block, Some(&text), &style).map_err(|e| e.to_string())?;
            }
            let bytes = Arc::new(pdfcraft_cos::write_incremental(&cos, &pdfcraft_cos::SaveOptions::default()).map_err(|e| e.to_string())?);
            Ok(TextEditPreview { page, bytes, config: self.config.clone() })
        })?
    }

    /// Preparing the background never changes working bytes, dirty state or undo history.
    pub fn text_edit_preview(&self, page: usize, block: usize) -> Result<TextEditPreview, String> {
        guard(|| {
            let editor = self.editor.as_ref().ok_or("the document can't be read")?;
            let mut cos = editor.cos.clone();
            pdfcraft_edit::clear_block(&mut cos, page, block).map_err(|e| e.to_string())?;
            let bytes = Arc::new(pdfcraft_cos::write_incremental(&cos, &pdfcraft_cos::SaveOptions::default()).map_err(|e| e.to_string())?);
            Ok(TextEditPreview { page, bytes, config: self.config.clone() })
        })?
    }

    /// The page beneath an added item while it is dragged: `index` counts the page's added
    /// items, as `Edit::DeleteContent` does. Read-only, like [`Self::text_edit_preview`].
    pub fn added_content_preview(&self, page: usize, index: usize) -> Result<TextEditPreview, String> {
        guard(|| {
            let editor = self.editor.as_ref().ok_or("the document can't be read")?;
            let mut cos = editor.cos.clone();
            pdfcraft_edit::delete_content(&mut cos, page, index).map_err(|e| e.to_string())?;
            let bytes = Arc::new(pdfcraft_cos::write_incremental(&cos, &pdfcraft_cos::SaveOptions::default()).map_err(|e| e.to_string())?);
            Ok(TextEditPreview { page, bytes, config: self.config.clone() })
        })?
    }

    /// The document without its marks of `kind`, on every page: what Update replaces them on, so
    /// its preview doesn't draw the new marks over the old ones (or tint the old background).
    /// Made once for all the pages a dialog steps through, as cloning and writing the document
    /// costs about a save. `None` when the document has none, and the thumbnails already are
    /// those pages. Read-only, like [`Self::text_edit_preview`].
    pub fn without_marks(&self, kind: crate::MarkKind) -> Result<Option<UnmarkedPages>, String> {
        if !self.marks().contains(&kind) {
            return Ok(None);
        }
        self.unmarked_by(false, |cos| {
            let n = pdfcraft_model::pages(cos).len();
            pdfcraft_edit::remove_marks(cos, &(0..n).collect::<Vec<_>>(), kind)
        })
    }

    /// The pages under the one header and footer recorded with `old`: without it and without what
    /// is drawn after it on its pages, with every other mark under it. Update of that header and
    /// footer puts the new one in its place (#5785), so its preview draws the draft on these and
    /// [`Self::over_header_footer`] over the draft. `None` when nothing records `old`. Read-only,
    /// like [`Self::without_marks`].
    pub fn without_header_footer(&self, old: &pdfcraft_edit::HeaderFooter) -> Result<Option<UnmarkedPages>, String> {
        if !self.marks().contains(&crate::MarkKind::HeaderFooter) {
            return Ok(None);
        }
        // A header and footer gone since the dialog read it removes nothing here: the thumbnail is the page.
        self.unmarked_by(false, |cos| pdfcraft_edit::under_header_footer(cos, old).or(Ok(0)))
    }

    /// What is drawn after the header and footer recorded with `old` on its pages, alone on
    /// transparent pages: what Update keeps over the one replacing it. `None` when nothing is.
    /// Read-only, like [`Self::without_marks`].
    pub fn over_header_footer(&self, old: &pdfcraft_edit::HeaderFooter) -> Result<Option<UnmarkedPages>, String> {
        if !self.marks().contains(&crate::MarkKind::HeaderFooter) {
            return Ok(None);
        }
        self.unmarked_by(true, |cos| pdfcraft_edit::over_header_footer(cos, old))
    }

    /// A copy of the document with `remove` applied, for the preview, on `transparent` pages:
    /// `None` when it removed nothing.
    fn unmarked_by(
        &self,
        transparent: bool,
        remove: impl FnOnce(&mut pdfcraft_cos::Document) -> Result<usize, pdfcraft_edit::EditError>,
    ) -> Result<Option<UnmarkedPages>, String> {
        guard(|| {
            let editor = self.editor.as_ref().ok_or("the document can't be read")?;
            let mut cos = editor.cos.clone();
            if remove(&mut cos).map_err(|e| e.to_string())? == 0 {
                return Ok(None);
            }
            let bytes = Arc::new(pdfcraft_cos::write_incremental(&cos, &pdfcraft_cos::SaveOptions::default()).map_err(|e| e.to_string())?);
            Ok(Some(UnmarkedPages {
                bytes,
                config: RenderConfig { transparent, ..self.config.clone() },
                parsed: None,
                #[cfg(test)]
                builds: 0,
            }))
        })?
    }

    /// Every page on a transparent sheet, as a mark placed behind the page content would find
    /// it: without the marks of `without` when it names a kind (what Update replaces), and with
    /// the white backdrops a background replaces taken away when `replace_backdrops`. Clear
    /// where a page paints nothing, so a preview can draw the mark over white paper and these
    /// pages over it. Read-only, like [`Self::text_edit_preview`].
    pub fn pages_on_glass(&self, without: Option<crate::MarkKind>, replace_backdrops: bool) -> Result<UnmarkedPages, String> {
        guard(|| {
            let editor = self.editor.as_ref().ok_or("the document can't be read")?;
            let mut cos = editor.cos.clone();
            let all: Vec<usize> = (0..pdfcraft_model::pages(&cos).len()).collect();
            if let Some(kind) = without {
                pdfcraft_edit::remove_marks(&mut cos, &all, kind).map_err(|e| e.to_string())?;
            }
            if replace_backdrops {
                // A background that paints nothing, added as OK adds one: the backdrops go the same way.
                let clear = pdfcraft_edit::Background { opacity: 0.0, replace_backdrop: true, ..Default::default() };
                pdfcraft_edit::add_background(&mut cos, &all, &clear, false).map_err(|e| e.to_string())?;
            }
            let bytes = Arc::new(pdfcraft_cos::write_incremental(&cos, &pdfcraft_cos::SaveOptions::default()).map_err(|e| e.to_string())?);
            Ok(UnmarkedPages {
                bytes,
                config: RenderConfig { transparent: true, ..self.config.clone() },
                parsed: None,
                #[cfg(test)]
                builds: 0,
            })
        })?
    }

    /// An added item alone, on a transparent page: what follows the pointer while it is dragged,
    /// so the page under its first place doesn't come along. Read-only, like
    /// [`Self::added_content_preview`].
    pub fn added_content_alone(&self, page: usize, index: usize) -> Result<TextEditPreview, String> {
        guard(|| {
            let editor = self.editor.as_ref().ok_or("the document can't be read")?;
            let mut cos = editor.cos.clone();
            pdfcraft_edit::isolate_content(&mut cos, page, index).map_err(|e| e.to_string())?;
            let bytes = Arc::new(pdfcraft_cos::write_incremental(&cos, &pdfcraft_cos::SaveOptions::default()).map_err(|e| e.to_string())?);
            Ok(TextEditPreview { page, bytes, config: RenderConfig { transparent: true, ..self.config.clone() } })
        })?
    }
}
