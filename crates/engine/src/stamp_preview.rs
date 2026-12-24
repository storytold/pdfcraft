//! A stamp while it is moved or resized: the page without it, and the stamp alone. Any other
//! comment while it is moved: the comment alone.

use std::sync::Arc;

use pdfcraft_cos::{SaveOptions, write_incremental};
use pdfcraft_render::{PageRenderer, RenderConfig, RenderPool, RenderRequest, RenderedPage};

use crate::{Document, guard};

/// Read-only layers for interactive movement and resizing: the page without the stamp, and the
/// stamp alone on a transparent page. Moving or resizing a stamp only changes its `/Rect`, which
/// its appearance is stretched to fit, so these two show the result before it is applied.
/// Preparing them never changes the working bytes, dirty flag or undo history.
pub struct StampPreview {
    page: usize,
    background: Arc<Vec<u8>>,
    stamp: Arc<Vec<u8>>,
    config: RenderConfig,
}

impl StampPreview {
    /// One worker for the page beneath the stamp.
    pub fn background_renderer(&self) -> RenderPool {
        RenderPool::new(self.background.clone(), 1, self.config.clone())
    }

    /// One worker for the stamp alone: its page has no content, no other annotations and no
    /// background, so only the stamp's own pixels are drawn.
    pub fn stamp_renderer(&self) -> RenderPool {
        RenderPool::new(self.stamp.clone(), 1, self.stamp_config())
    }

    /// The page beneath the stamp, rendered synchronously with the renderer's normal pixel limits.
    pub fn render_background(&self, scale: f32) -> Result<RenderedPage, String> {
        self.render(&self.background, self.config.clone(), scale)
    }

    /// The stamp alone on a transparent page, rendered like [`Self::render_background`].
    pub fn render_stamp(&self, scale: f32) -> Result<RenderedPage, String> {
        self.render(&self.stamp, self.stamp_config(), scale)
    }

    fn stamp_config(&self) -> RenderConfig {
        RenderConfig { transparent: true, ..self.config.clone() }
    }

    fn render(&self, bytes: &Arc<Vec<u8>>, config: RenderConfig, scale: f32) -> Result<RenderedPage, String> {
        if !scale.is_finite() || scale <= 0.0 {
            return Err("preview scale must be finite and positive".into());
        }
        guard(|| {
            let out = PageRenderer::new(bytes.clone(), config).render(RenderRequest { page: self.page, scale, ..Default::default() });
            if let Some(e) = &out.error {
                return Err(e.clone());
            }
            Ok(out)
        })?
    }
}

impl Document {
    /// The layers that show the stamp at `(page, index)` moved or resized as it is dragged.
    /// `None` for an annotation that isn't a stamp, or one without an appearance to draw.
    pub fn stamp_preview(&self, page: usize, index: usize) -> Result<Option<StampPreview>, String> {
        guard(|| {
            let editor = self.editor.as_ref().ok_or("the document can't be read")?;
            let is_stamp = self.info.annotations.iter().any(|a| a.page == page && a.index == index && a.subtype == "Stamp");
            if !is_stamp {
                return Ok(None);
            }
            let mut stamp = editor.cos.clone();
            if !pdfcraft_annot::isolate_annotation(&mut stamp, page, index).map_err(|e| e.to_string())? {
                return Ok(None);
            }
            let mut background = editor.cos.clone();
            pdfcraft_annot::lift_annotation(&mut background, page, index).map_err(|e| e.to_string())?;
            // The page beneath as it is displayed: comments without an appearance get theirs.
            let background = pdfcraft_annot::with_missing_appearances(&background).unwrap_or(background);
            let write = |cos: &pdfcraft_cos::Document| write_incremental(cos, &SaveOptions::default()).map(Arc::new).map_err(|e| e.to_string());
            Ok(Some(StampPreview { page, background: write(&background)?, stamp: write(&stamp)?, config: self.config.clone() }))
        })?
    }
}

/// Comments alone on a transparent page, for drawing them where they go while they are moved.
/// The page beneath keeps showing them where they were until the move is applied: rendering the page
/// without it would cost a whole page's render at every drag on a heavy plan. Read-only, as
/// [`StampPreview`] is.
pub struct CommentLayer {
    page: usize,
    bytes: Arc<Vec<u8>>,
    config: RenderConfig,
}

impl CommentLayer {
    /// One worker for the comments alone: their page has no content and no other annotations.
    pub fn renderer(&self) -> RenderPool {
        RenderPool::new(self.bytes.clone(), 1, self.transparent())
    }

    /// The comments alone, rendered synchronously with the renderer's normal pixel limits.
    pub fn render(&self, scale: f32) -> Result<RenderedPage, String> {
        if !scale.is_finite() || scale <= 0.0 {
            return Err("preview scale must be finite and positive".into());
        }
        guard(|| {
            let out =
                PageRenderer::new(self.bytes.clone(), self.transparent()).render(RenderRequest { page: self.page, scale, ..Default::default() });
            if let Some(e) = &out.error {
                return Err(e.clone());
            }
            Ok(out)
        })?
    }

    fn transparent(&self) -> RenderConfig {
        RenderConfig { transparent: true, ..self.config.clone() }
    }
}

impl Document {
    /// The comments at `indices` on `page` alone (the ones moved together), drawn as on screen:
    /// one without an appearance of its own gets the one the page view draws. `None` when one
    /// of them doesn't exist or none has anything to draw.
    pub fn comment_layer(&self, page: usize, indices: &[usize]) -> Result<Option<CommentLayer>, String> {
        guard(|| {
            let editor = self.editor.as_ref().ok_or("the document can't be read")?;
            if indices.is_empty() || !indices.iter().all(|&i| self.info.annotations.iter().any(|a| a.page == page && a.index == i)) {
                return Ok(None);
            }
            let mut alone = pdfcraft_annot::with_missing_appearances(&editor.cos).unwrap_or_else(|| editor.cos.clone());
            if !pdfcraft_annot::isolate_annotations(&mut alone, page, indices).map_err(|e| e.to_string())? {
                return Ok(None);
            }
            let bytes = write_incremental(&alone, &SaveOptions::default()).map(Arc::new).map_err(|e| e.to_string())?;
            Ok(Some(CommentLayer { page, bytes, config: self.config.clone() }))
        })?
    }
}

/// The page as it is displayed with one comment left out: what lies under that comment, to cover
/// it where it was while it is drawn where it goes. Made cheaply on the interface thread
/// ([`Document::comment_under`]); [`Self::render`], which reads the display bytes as the page view
/// does and only hides the comment, runs on a worker. Nothing is copied or written out.
#[derive(Clone)]
pub struct CommentUnder {
    display: Arc<Vec<u8>>,
    config: RenderConfig,
    page: usize,
    index: usize,
    subtype: String,
    rect: [f32; 4],
}

impl CommentUnder {
    /// A tile of the page without the comment. `None` for a comment the renderer can't tell apart
    /// (one written inline in the page's /Annots), or a render that panicked.
    pub fn render(&self, request: RenderRequest) -> Option<RenderedPage> {
        guard(|| {
            let id =
                pdfcraft_render::annotation_object(&self.display, self.config.password.as_deref(), self.page, self.index, &self.subtype, self.rect)?;
            let mut config = self.config.clone();
            Arc::make_mut(&mut config.annotations).insert(0, (id.0, id.1, false));
            Some(PageRenderer::new(self.display.clone(), config).render(request))
        })
        .ok()
        .flatten()
    }

    /// Whether `doc` is still displayed with the settings this was made with: not after its reading
    /// colours changed, its comments were hidden or its layers turned on or off, when a picture of
    /// it is out of date. An edit leaves them as they are.
    pub fn displays_as(&self, doc: &Document) -> bool {
        let now = crate::display_config(&doc.config);
        (now.reading_colors, now.hide_comments, &now.layers) == (self.config.reading_colors, self.config.hide_comments, &self.config.layers)
    }
}

impl Document {
    /// The page `page` as it is displayed with only the comment `index` left out ([`CommentUnder`]).
    /// `None` for a comment written inline in the page's /Annots, which can't be left out.
    pub fn comment_under(&self, page: usize, index: usize) -> Option<CommentUnder> {
        let a = self.info.annotations.iter().find(|a| (a.page, a.index) == (page, index))?;
        let editor = self.editor.as_ref()?;
        if pdfcraft_annot::annotation_written_inline(&editor.cos, page, index).unwrap_or(true) {
            return None;
        }
        Some(CommentUnder {
            display: self.display.clone(),
            config: crate::live_scripts::screen_config(self),
            page,
            index,
            subtype: a.subtype.clone(),
            rect: a.rect,
        })
    }
}

/// One comment alone in a one-page document of its own, with the page box of the page it is
/// on: moved, resized or reshaped there by the same code that edits the document, so it can be
/// drawn as it is going to look at every step of a drag (its real stroke, fill, dash and
/// endings, sharp at any zoom) without writing out the whole document again. Read-only, as
/// [`StampPreview`] is.
pub struct CommentShape {
    doc: pdfcraft_cos::Document,
    config: RenderConfig,
}

/// A change of a [`CommentShape`], in user space.
#[derive(Clone, Debug, PartialEq)]
pub enum ShapeChange {
    /// As it is.
    None,
    Move {
        dx: f64,
        dy: f64,
    },
    Resize {
        rect: [f64; 4],
    },
    Reshape {
        points: Vec<[f64; 2]>,
    },
}

impl CommentShape {
    /// The comment with `change`, written out (a few kilobytes), and its `/Rect` then: what to
    /// render and the box to render. Its page is page 0.
    pub fn with(&self, change: &ShapeChange) -> Result<(Arc<Vec<u8>>, [f64; 4]), String> {
        guard(|| {
            let mut doc = self.doc.clone();
            let meta = pdfcraft_annot::Meta { date: None, id: String::new() };
            match change {
                ShapeChange::None => Ok(()),
                ShapeChange::Move { dx, dy } => pdfcraft_annot::move_annotation(&mut doc, 0, 0, *dx, *dy, &meta),
                ShapeChange::Resize { rect } => pdfcraft_annot::set_rect(&mut doc, 0, 0, *rect, &meta),
                ShapeChange::Reshape { points } => pdfcraft_annot::set_points(&mut doc, 0, 0, points, &meta),
            }
            .map_err(|e| e.to_string())?;
            let rect = || -> Option<[f64; 4]> {
                let page = pdfcraft_model::page_at(&doc, 0)?;
                let annots = doc.resolve(page.dict.get(b"Annots")?);
                let annot = doc.resolve(annots.as_array()?.first()?);
                let r = doc.resolve(annot.as_dict()?.get(b"Rect")?);
                let n: Vec<f64> = r.as_array()?.iter().filter_map(|v| doc.resolve(v).as_f64()).collect();
                let [x0, y0, x1, y1] = <[f64; 4]>::try_from(n).ok()?;
                Some([x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)])
            };
            let rect = rect().ok_or("the comment has no box")?;
            let bytes = write_incremental(&doc, &SaveOptions::default()).map_err(|e| e.to_string())?;
            Ok((Arc::new(bytes), rect))
        })?
    }

    /// `bytes` from [`Self::with`] rendered now, on this thread: the comment alone on a
    /// transparent page. A few hundred microseconds for a tile of one comment, so a drag can draw
    /// the comment where the pointer is in the same frame.
    pub fn render(&self, bytes: Arc<Vec<u8>>, request: RenderRequest) -> RenderedPage {
        PageRenderer::new(bytes, RenderConfig { transparent: true, ..self.config.clone() }).render(request)
    }
}

impl Document {
    /// The comment `index` on `page` alone, to move, resize or reshape as it is dragged, drawn as
    /// on screen (one without an appearance of its own gets the one the page view draws). `None`
    /// when it doesn't exist, has nothing to draw, or is on a layer: the copy numbers its objects
    /// anew, so the layers the viewer turned on or off can't be told there. It copies the document
    /// once.
    pub fn comment_shape(&self, page: usize, index: usize) -> Result<Option<CommentShape>, String> {
        guard(|| {
            let editor = self.editor.as_ref().ok_or("the document can't be read")?;
            if !self.info.annotations.iter().any(|a| a.page == page && a.index == index)
                || pdfcraft_annot::annotation_on_layer(&editor.cos, page, index).map_err(|e| e.to_string())?
            {
                return Ok(None);
            }
            let mut alone = pdfcraft_annot::with_missing_appearances(&editor.cos).unwrap_or_else(|| editor.cos.clone());
            if !pdfcraft_annot::isolate_annotations(&mut alone, page, &[index]).map_err(|e| e.to_string())? {
                return Ok(None);
            }
            // The page alone, with nothing on it but the comment: a document of a few objects.
            let doc = pdfcraft_organize::extract_pages(&alone, &[page]).map_err(|e| e.to_string())?;
            // The layers the viewer turned on or off are named by the document's object numbers, which
            // the copy doesn't keep.
            let config = RenderConfig { layers: Arc::default(), print_layers: None, ..self.config.clone() };
            Ok(Some(CommentShape { doc, config }))
        })?
    }
}
