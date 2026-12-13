//! Compare files: the text differences between two open documents, a report, and the
//! differences marked as comments in the newer one.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use pdfcraft_cos::ObjRef;

pub use pdfcraft_compare::{Change, Comparison, Kind, Side};
// How far Office export reads into form XObjects; `OfficeExport::truncated_pages` lists the pages
// that draw more.
pub use pdfcraft_edit::{MAX_FORM_DEPTH, MAX_FORM_VISITS};

use crate::{DocId, Edit, EditError, Markup, NewAnnotation, NoteIcon, Session, Shape};

/// Most bytes of encoded pictures one Office export prepares, counting each image object once
/// (the Word and PowerPoint writers keep at most 512 MiB of them as well).
pub const MAX_EXPORT_IMAGE_BYTES: usize = 512 << 20;

/// Most vector points retained across one Word export, in addition to the bounded page being
/// read. Shared content streams must not multiply retained artwork by the document's page count.
pub const MAX_EXPORT_SHAPE_POINTS: usize = 2_000_000;

/// Most estimated bytes retained in prepared Word fields across the whole export. Repeated
/// widgets can share one large PDF value or option list; charge each copy before allocating it.
const MAX_EXPORT_FIELD_BYTES: usize = 16 << 20;

/// One page of a visual compare ([`Session::compare_visual_pages`]).
#[derive(Clone, Debug, PartialEq)]
pub struct VisualPage {
    /// 0-based page.
    pub page: usize,
    /// Where the newer page looks different, as user-space boxes in the newer document.
    pub regions: Vec<[f64; 4]>,
    /// How alike the two renderings look ([`pdfcraft_compare::structural_similarity`]): 1 for
    /// the same picture, lower the more they differ. `None` when the page was not compared: a
    /// render failed or the two pages render at different sizes.
    pub similarity: Option<f64>,
}

/// Acrobat's compare colours: replaced blue, inserted green, deleted red.
pub fn colour(kind: Kind) -> crate::Rgb {
    match kind {
        Kind::Replaced => [0.2, 0.45, 0.95],
        Kind::Inserted => [0.2, 0.75, 0.3],
        Kind::Deleted => [0.9, 0.25, 0.25],
    }
}

/// Merge word boxes into rectangles, keeping each rectangle on a single page. Rectangles are
/// never merged across a page boundary, so a change that spans pages keeps one rectangle per
/// page instead of attaching later-page rectangles to the first page.
fn rects_for_words(words: &[pdfcraft_compare::Word]) -> (Vec<[f64; 4]>, Vec<usize>) {
    let mut out: Vec<[f64; 4]> = Vec::new();
    let mut pages: Vec<usize> = Vec::new();
    for w in words {
        let r = w.rect;
        if let Some(last) = out.last_mut() {
            let last_page = pages.last().copied().unwrap_or(w.page);
            if last_page == w.page
                && (last[1] - r[1]).abs() < (r[3] - r[1]).max(1.0) * 0.5
                && r[0] - last[2] < (r[3] - r[1]).max(4.0) * 2.0
                && r[0] >= last[0] - 1.0
            {
                last[0] = last[0].min(r[0]);
                last[1] = last[1].min(r[1]);
                last[2] = last[2].max(r[2]);
                last[3] = last[3].max(r[3]);
                continue;
            }
        }
        out.push(r);
        pages.push(w.page);
    }
    (out, pages)
}

fn rects_overlap(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] < b[2] && a[2] > b[0] && a[1] < b[3] && a[3] > b[1]
}

/// The first run of `text`'s words at or after `from` that reads as `text` and, for a change
/// with a position, sits where the change was found: on its page and inside its rectangles (or
/// its anchor). `None` when the document holds no such run.
fn find_run(words: &[pdfcraft_compare::Word], text: &str, from: usize, page: usize, rects: &[[f64; 4]], near: Option<[f64; 4]>) -> Option<usize> {
    let wanted: Vec<&str> = text.split_whitespace().collect();
    let count = wanted.len();
    if count == 0 || count > words.len() || from > words.len() - count {
        return None;
    }
    let positional = !rects.is_empty() || near.is_some();
    (from..=words.len() - count).find(|&start| {
        let run = &words[start..start + count];
        run.iter().zip(&wanted).all(|(word, text)| word.text == *text)
            && run[0].page == page
            && (!positional
                || if rects.is_empty() {
                    near.is_some_and(|anchor| rects_overlap(run[0].rect, anchor))
                } else {
                    run.iter().all(|word| rects.iter().any(|rect| rects_overlap(word.rect, *rect)))
                })
    })
}

impl crate::Document {
    /// Standards ▸ Verify PDF/A: the rules the document breaks for `level`.
    pub fn pdfa_verify(&self, level: pdfcraft_preflight::Level) -> Vec<pdfcraft_preflight::Issue> {
        self.editor.as_ref().map(|e| pdfcraft_preflight::verify(&e.cos, level)).unwrap_or_default()
    }

    /// The standards the document declares (Standards panel).
    pub fn standards(&self) -> pdfcraft_preflight::Declared {
        self.editor.as_ref().map(|e| pdfcraft_preflight::declared(&e.cos)).unwrap_or_default()
    }

    /// Every word of the document in reading order, with page and box.
    pub fn words(&self) -> Vec<pdfcraft_compare::Word> {
        self.words_on_pages(&[])
    }

    /// [`Self::words`] of the 0-based `pages` only (every page when empty): pages not
    /// selected are skipped before any text is extracted from them.
    pub fn words_on_pages(&self, pages: &[usize]) -> Vec<pdfcraft_compare::Word> {
        let config = pdfcraft_render::RenderConfig { password: self.password.as_deref().map(Arc::from), ..Default::default() };
        let mut r = pdfcraft_render::PageRenderer::new(self.bytes.clone(), config);
        let mut out = Vec::new();
        for (page, info) in self.info.pages.iter().enumerate() {
            if !pages.is_empty() && !pages.contains(&page) {
                continue;
            }
            let res = r.render(pdfcraft_render::RenderRequest { page, kind: pdfcraft_render::RequestKind::Text, scale: 1.0, ..Default::default() });
            if let Some(t) = res.text {
                out.extend(crate::js::page_words(&t, info).into_iter().map(|(text, rect)| pdfcraft_compare::Word { text, page, rect }));
            }
        }
        out
    }
}

impl Session {
    /// Compare files: the text differences from document `old` to document `new`. The result
    /// carries both documents' text, so both must allow copying it.
    pub fn compare(&self, old: DocId, new: DocId) -> Result<Comparison, EditError> {
        self.compare_pages(old, new, &[])
    }

    /// [`Session::compare`], restricted to the 0-based `pages` (every page when empty):
    /// words on other pages take no part in the diff.
    pub fn compare_pages(&self, old: DocId, new: DocId, pages: &[usize]) -> Result<Comparison, EditError> {
        let a = self.get(old).ok_or(EditError::NoDocument)?;
        let b = self.get(new).ok_or(EditError::NoDocument)?;
        a.check_copying()?;
        b.check_copying()?;
        let (old_words, new_words) = (a.words_on_pages(pages), b.words_on_pages(pages));
        let mut c = pdfcraft_compare::compare(&old_words, &new_words);
        let new_pages = b.info.pages.len();
        for ch in &mut c.changes {
            // A deletion keeps the newer document's own anchor when it has one. Otherwise it goes
            // on the old page when the newer document has that page, or else on the newer
            // document's last page, at its top left.
            if ch.new.rects.is_empty() && ch.new.near.is_none() {
                let page = ch.old.page.min(new_pages.saturating_sub(1));
                ch.new.page = page;
                ch.new.near = if ch.old.page == page { ch.old.rects.first().copied() } else { None };
                if ch.new.near.is_none() {
                    ch.new.near = b.info.pages.get(page).map(|info| info.crop.map(f64::from));
                }
            }
            if ch.old.rects.is_empty() {
                ch.old.page = ch.new.page;
                if ch.old.near.is_none() {
                    ch.old.near = ch.new.rects.first().copied();
                }
            }
        }
        Ok(c)
    }

    /// Visual compare: regions where page n of `new` looks different from page n of `old`
    /// (rendered at `dpi`), as (page, user-space box in `new`). Every shared page is
    /// compared when `pages` is empty, otherwise only the selected pages are rendered.
    pub fn compare_visual(&self, old: DocId, new: DocId, dpi: f32) -> Result<Vec<(usize, [f64; 4])>, EditError> {
        self.compare_visual_on_pages(old, new, dpi, &[])
    }

    /// [`Session::compare_visual`] of the 0-based `pages` only (every shared page when
    /// empty): pages not selected are skipped before any of them is rendered.
    pub fn compare_visual_on_pages(&self, old: DocId, new: DocId, dpi: f32, pages: &[usize]) -> Result<Vec<(usize, [f64; 4])>, EditError> {
        let pages = self.visual_pages(old, new, dpi, pages, false)?;
        Ok(pages.into_iter().flat_map(|p| p.regions.into_iter().map(move |r| (p.page, r))).collect())
    }

    /// [`Session::compare_visual_on_pages`] page by page, with each page's structural
    /// similarity: one entry for every selected page both documents have, in order.
    pub fn compare_visual_pages(&self, old: DocId, new: DocId, dpi: f32, pages: &[usize]) -> Result<Vec<VisualPage>, EditError> {
        self.visual_pages(old, new, dpi, pages, true)
    }

    /// The visual compare, scoring each page's similarity only when `score` is set.
    fn visual_pages(&self, old: DocId, new: DocId, dpi: f32, pages: &[usize], score: bool) -> Result<Vec<VisualPage>, EditError> {
        let a = self.get(old).ok_or(EditError::NoDocument)?;
        let b = self.get(new).ok_or(EditError::NoDocument)?;
        let renderer = |d: &crate::Document| {
            pdfcraft_render::PageRenderer::new(
                d.bytes.clone(),
                pdfcraft_render::RenderConfig { password: d.password.as_deref().map(Arc::from), ..Default::default() },
            )
        };
        let (mut ra, mut rb) = (renderer(a), renderer(b));
        let scale = dpi.clamp(18.0, 150.0) / 72.0;
        let mut out = Vec::new();
        for (page, info) in b.info.pages.iter().enumerate().take(a.info.pages.len()) {
            if !pages.is_empty() && !pages.contains(&page) {
                continue;
            }
            let req = pdfcraft_render::RenderRequest { page, scale, ..Default::default() };
            let (x, y) = (ra.render(req), rb.render(req));
            let mut entry = VisualPage { page, regions: Vec::new(), similarity: None };
            if x.error.is_none() && y.error.is_none() {
                let (x, y) = ((&x.rgba[..], x.width, x.height), (&y.rgba[..], y.width, y.height));
                entry.similarity = if score { pdfcraft_compare::structural_similarity(x, y) } else { None };
                let s = y.1 as f32 / info.width.max(1e-3);
                for r in pdfcraft_compare::visual_regions(y, x, 24) {
                    let p = info.view_to_user(r[0] as f32 / s, r[1] as f32 / s);
                    let q = info.view_to_user(r[2] as f32 / s, r[3] as f32 / s);
                    entry.regions.push([p[0].min(q[0]) as f64, p[1].min(q[1]) as f64, p[0].max(q[0]) as f64, p[1].max(q[1]) as f64]);
                }
            }
            out.push(entry);
        }
        Ok(out)
    }

    /// The compare report as a new PDF (not opened).
    pub fn compare_report(&self, old: DocId, new: DocId) -> Result<Arc<Vec<u8>>, EditError> {
        self.compare_report_of(old, new, &[])
    }

    /// [`Session::compare_report`] of the changes on `pages` ([`Session::compare_pages`]).
    pub fn compare_report_of(&self, old: DocId, new: DocId, pages: &[usize]) -> Result<Arc<Vec<u8>>, EditError> {
        let c = self.compare_pages(old, new, pages)?;
        let name = |id| self.get(id).map(|d| d.name.clone()).unwrap_or_default();
        self.create_report("Compare Report", &pdfcraft_compare::report(&c, &name(old), &name(new)))
    }

    /// Mark the differences in `new` as comments: highlights over replaced and inserted text
    /// (blue, green) and a note where text was deleted (red), authored "Compare". One undoable
    /// step; returns how many comments were added.
    pub fn mark_differences(&mut self, old: DocId, new: DocId) -> Result<usize, EditError> {
        self.mark_differences_of(old, new, &[])
    }

    /// [`Session::mark_differences`] of the changes on `pages` ([`Session::compare_pages`]).
    pub fn mark_differences_of(&mut self, old: DocId, new: DocId, pages: &[usize]) -> Result<usize, EditError> {
        let c = self.compare_pages(old, new, pages)?;
        let old_words = {
            let a = self.get(old).ok_or(EditError::NoDocument)?;
            a.words_on_pages(pages)
        };
        let new_words = {
            let b = self.get(new).ok_or(EditError::NoDocument)?;
            b.words_on_pages(pages)
        };
        let new_page_crops: Vec<Option<[f64; 4]>> =
            self.get(new).map(|d| d.info.pages.iter().map(|info| Some(info.crop.map(f64::from))).collect()).unwrap_or_default();
        let new_pages = new_page_crops.len();
        // `compare` groups consecutive edits into one `Change`, and a change's new-side
        // words are a contiguous run of `new_words` with unchanged words between changes.
        // Track where the next run may start instead of counting only changed words, so
        // unchanged words before a change are not mistaken for its words.
        let mut new_search_from = 0usize;
        let mut old_search_from = 0usize;
        let mut edits = Vec::new();
        for ch in &c.changes {
            let color = colour(ch.kind);
            let contents = match ch.kind {
                Kind::Replaced => format!("Replaced: \"{}\" with \"{}\"", ch.old.text, ch.new.text),
                Kind::Inserted => format!("Inserted: \"{}\"", ch.new.text),
                Kind::Deleted => format!("Deleted: \"{}\"", ch.old.text),
            };
            // `compare` groups consecutive edits into one `Change`, and a change's new-side
            // words are a contiguous run of `new_words` with unchanged words between changes:
            // search on from the previous change's end first, then from the start.
            let new_slice = match find_run(&new_words, &ch.new.text, new_search_from, ch.new.page, &ch.new.rects, ch.new.near)
                .or_else(|| find_run(&new_words, &ch.new.text, 0, ch.new.page, &ch.new.rects, ch.new.near))
            {
                Some(start) => {
                    let count = ch.new.text.split_whitespace().count();
                    new_search_from = (start + count).min(new_words.len());
                    &new_words[start..start + count]
                }
                // The change's words aren't in the document as words (spacing, ligatures): the
                // rectangles the diff found are used as they are.
                None => &new_words[0..0],
            };

            let old_word_count = ch.old.text.split_whitespace().count();
            let mut old_slice = None;
            if old_word_count > 0 && old_word_count <= old_words.len() {
                let found = find_run(&old_words, &ch.old.text, old_search_from, ch.old.page, &ch.old.rects, ch.old.near)
                    .or_else(|| find_run(&old_words, &ch.old.text, 0, ch.old.page, &ch.old.rects, ch.old.near));
                if let Some(start) = found {
                    old_search_from = (start + old_word_count).min(old_words.len());
                    if ch.kind == Kind::Deleted {
                        old_slice = Some(&old_words[start..start + old_word_count]);
                    }
                }
            }

            if ch.kind == Kind::Deleted {
                if let Some(slice) = old_slice {
                    let mut pages_in_order: Vec<usize> = Vec::new();
                    for w in slice {
                        if !pages_in_order.contains(&w.page) {
                            pages_in_order.push(w.page);
                        }
                    }
                    for page in pages_in_order {
                        let first_rect = slice.iter().filter(|w| w.page == page).map(|w| w.rect).next();
                        let target_page = if page < new_pages { page } else { new_pages.saturating_sub(1) };
                        let near = if page == target_page { first_rect } else { None };
                        let near = near.or_else(|| new_page_crops.get(target_page).copied().flatten());
                        let Some(r) = near else { continue };
                        let shape = Shape::Note { at: [r[0], r[3]], icon: NoteIcon::Note };
                        let mut style = crate::Style::default_for(&shape);
                        style.color = color;
                        edits.push(Edit::AddAnnotation(NewAnnotation {
                            page: target_page,
                            shape,
                            style,
                            contents: contents.clone(),
                            author: "Compare".into(),
                        }));
                    }
                    continue;
                }

                let mut pages_in_order: Vec<usize> =
                    if ch.old.page <= ch.old.last_page { (ch.old.page..=ch.old.last_page).collect() } else { vec![ch.old.page] };
                pages_in_order.retain(|p| pages.is_empty() || pages.contains(p));
                pages_in_order.sort();
                pages_in_order.dedup();
                if pages_in_order.is_empty() {
                    pages_in_order.push(ch.old.page);
                }
                for page in pages_in_order {
                    let target_page = if page < new_pages { page } else { new_pages.saturating_sub(1) };
                    let first_rect = if page == target_page { new_words.iter().find(|w| w.page == target_page).map(|w| w.rect) } else { None };
                    let near = first_rect.or_else(|| new_page_crops.get(target_page).copied().flatten());
                    let Some(r) = near else { continue };
                    let shape = Shape::Note { at: [r[0], r[3]], icon: NoteIcon::Note };
                    let mut style = crate::Style::default_for(&shape);
                    style.color = color;
                    edits.push(Edit::AddAnnotation(NewAnnotation {
                        page: target_page,
                        shape,
                        style,
                        contents: contents.clone(),
                        author: "Compare".into(),
                    }));
                }
                continue;
            }
            if ch.new.rects.is_empty() {
                let Some(r) = ch.new.near else { continue };
                let shape = Shape::Note { at: [r[0], r[3]], icon: NoteIcon::Note };
                let mut style = crate::Style::default_for(&shape);
                style.color = color;
                edits.push(Edit::AddAnnotation(NewAnnotation { page: ch.new.page, shape, style, contents, author: "Compare".into() }));
                continue;
            }
            // A change can span several pages, and its rectangles keep their own pages. Re-derive
            // the rectangles from the change's words so later-page rectangles are not attached to
            // the first page or lost.
            let (rects, rect_pages) = rects_for_words(new_slice);
            let (rects, rect_pages) =
                if rects.is_empty() { (ch.new.rects.clone(), vec![ch.new.page; ch.new.rects.len()]) } else { (rects, rect_pages) };
            let mut pages_in_order: Vec<usize> = Vec::new();
            for page in &rect_pages {
                if !pages_in_order.contains(page) {
                    pages_in_order.push(*page);
                }
            }
            for page in pages_in_order {
                let rects: Vec<[f64; 4]> = rects.iter().zip(&rect_pages).filter(|(_, p)| **p == page).map(|(r, _)| *r).collect();
                let shape = Shape::TextMarkup {
                    kind: Markup::Highlight,
                    quads: rects.iter().map(|r| [r[0], r[3], r[2], r[3], r[0], r[1], r[2], r[1]]).collect(),
                };
                let mut style = crate::Style::default_for(&shape);
                style.color = color;
                edits.push(Edit::AddAnnotation(NewAnnotation { page, shape, style, contents: contents.clone(), author: "Compare".into() }));
            }
        }
        let n = edits.len();
        if n > 0 {
            self.apply(new, Edit::Batch { label: "Mark differences".into(), edits })?;
        }
        Ok(n)
    }
}

/// Export a PDF ▸ Word, PowerPoint, HTML or RTF.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfficeFormat {
    Docx,
    Pptx,
    Html,
    /// CSS-free HTML that preserves text and inline images but drops colours and layout styling.
    HtmlSimple,
    Rtf,
    Markdown,
}

impl OfficeFormat {
    pub fn extension(self) -> &'static str {
        match self {
            OfficeFormat::Docx => "docx",
            OfficeFormat::Pptx => "pptx",
            OfficeFormat::Html => "html",
            OfficeFormat::HtmlSimple => "html",
            OfficeFormat::Rtf => "rtf",
            OfficeFormat::Markdown => "md",
        }
    }

    pub fn from_extension(ext: &str) -> Option<OfficeFormat> {
        match ext.to_ascii_lowercase().as_str() {
            "docx" => Some(OfficeFormat::Docx),
            "pptx" => Some(OfficeFormat::Pptx),
            "html" | "htm" => Some(OfficeFormat::Html),
            "rtf" => Some(OfficeFormat::Rtf),
            "md" | "markdown" => Some(OfficeFormat::Markdown),
            _ => None,
        }
    }
}

/// A Word, PowerPoint, HTML, RTF or Markdown export ([`crate::Document::export_office_checked`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OfficeExport {
    /// The exported file.
    pub bytes: Vec<u8>,
    /// Pages (0-based) the export left something out of to stay bounded on hostile files: content
    /// past what one page may decode (its text is missing from `bytes`), forms nested deeper than
    /// [`MAX_FORM_DEPTH`] or more of them than [`MAX_FORM_VISITS`] (their text and images are
    /// missing), pictures past [`MAX_EXPORT_IMAGE_BYTES`] or past what
    /// one export may decode (those pictures are missing), or, on a page whose layout Word keeps,
    /// paths past [`pdfcraft_edit::MAX_PAGE_SHAPES`] or that couldn't be read, points past the
    /// document-wide [`MAX_EXPORT_SHAPE_POINTS`] limit, prepared field payloads past 16 MiB
    /// across the document, and shapes, points,
    /// fields or list items past what a Word page holds ([`pdfcraft_export::docx_checked`]: only
    /// those are missing; the page's text and images stay). Radio groups retain locked controls
    /// instead of editable independent checkboxes; pages losing radio editability are listed too.
    /// Word also lists the pages that lost a picture to the most pictures one document holds.
    /// RTF also lists the pages that lost a picture to
    /// its own limits (it repeats a picture's data at every placement) or one whose rotation it
    /// couldn't bake in; their other content is kept. A picture no format can encode (a JPX image,
    /// say) is left out of every format without being listed.
    pub truncated_pages: Vec<usize>,
}

/// An image object prepared for Office export: its file extension and encoded bytes, or why it is
/// left out (`Err(true)`: past [`MAX_EXPORT_IMAGE_BYTES`], or what the export may decode;
/// `Err(false)`: it can't be encoded).
type PreparedImage = Result<(&'static str, Arc<[u8]>), bool>;

/// Displayed points per user-space unit on `info`'s page (`/UserUnit`), 1 when the page has no
/// usable size.
pub(crate) fn display_unit(info: &pdfcraft_render::PageInfo) -> f64 {
    let crop_width = f64::from(info.crop[2] - info.crop[0]);
    let display_width = f64::from(if info.rotation.is_multiple_of(180) { info.width } else { info.height });
    if crop_width > 0.0 && crop_width.is_finite() && display_width.is_finite() { display_width / crop_width } else { 1.0 }
}

/// Bold and italic as a font's name says them (`Arial-BoldItalicMT`).
pub(crate) fn weight_and_slant(base_font: &str) -> (bool, bool) {
    pdfcraft_export::font_weight_and_slant(base_font)
}

/// A form field's widget as an exported field, its box on the visible page (`visible`).
fn export_field(
    cos: &pdfcraft_cos::Document,
    f: &pdfcraft_forms::Field,
    w: &pdfcraft_forms::Widget,
    visible: &dyn Fn([f64; 4]) -> [f64; 4],
    unit: f64,
    looks: &mut Looks,
    prepared: &FieldPreparation<'_>,
) -> Option<pdfcraft_export::Field> {
    use pdfcraft_forms::{FieldKind, flags};
    let kind = match f.kind {
        FieldKind::Text => pdfcraft_export::FieldKind::Text {
            value: prepared.text.clone().unwrap_or_else(|| f.value.join("")),
            multiline: f.has(flags::MULTILINE),
            comb: f.is_comb().then_some(f.max_len).flatten(),
            max_len: f.max_len.filter(|n| *n > 0),
        },
        FieldKind::CheckBox => {
            pdfcraft_export::FieldKind::Check { checked: prepared.button_on(f, w), on_state: w.on_state.clone().unwrap_or_default() }
        }
        // A group's buttons are those the export keeps: shown, and on a page.
        FieldKind::Radio => pdfcraft_export::FieldKind::Radio { checked: prepared.button_on(f, w), buttons: prepared.buttons },
        FieldKind::Combo | FieldKind::List => pdfcraft_export::FieldKind::Choice {
            value: prepared.shown.join(", "),
            options: f.options.iter().map(|(_, shown)| shown.clone()).collect(),
            // A combo box that takes typed text as well as its choices.
            editable: f.kind == FieldKind::Combo && f.has(flags::EDIT),
        },
        FieldKind::PushButton | FieldKind::Signature => return None,
    };
    // The font size and border width are in the page's units, as its box is: `unit` scales them
    // as it scales the page's text and strokes (a page with `/UserUnit` 2 draws them twice as big).
    let (border, background) = widget_look(cos, w);
    let appearance = widget_appearance(cos, w, looks);
    let background = background.or_else(|| appearance.and_then(|a| a.background));
    // An appearance-only boundary is still visible; an empty appearance must not acquire one.
    let border = border.or_else(|| {
        let look = appearance?;
        let bounds = look.bounds?;
        // A line is as much wider on the page as the appearance is: its `/BBox`, through its
        // `/Matrix`, is fitted to the widget's rectangle (ISO 32000-2 §12.5.5), wherever in it
        // the border is drawn. An appearance without a usable box is measured by its border.
        let (frame, [a, b, c, d]) = look.frame.unwrap_or(([bounds[2] - bounds[0], bounds[3] - bounds[1]], [1.0, 0.0, 0.0, 1.0]));
        let sx = (w.rect[2] - w.rect[0]) / frame[0];
        let sy = (w.rect[3] - w.rect[1]) / frame[1];
        // Compose the fit with the appearance matrix before choosing one width for both
        // axes. The fit can undo a stretch in only one direction, even after a quarter turn.
        let scale = (sx * a).hypot(sy * b).min((sx * c).hypot(sy * d));
        let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        look.border.map(|b| pdfcraft_export::Stroke { color: b.color, width: (b.width * scale).max(0.25), dashed: b.dashed })
    });
    let border = border.map(|b| pdfcraft_export::Stroke { width: b.width * unit, ..b });
    // A widget may override its field's default appearance, as the PDF appearance writer does.
    let widget = cos.get(w.obj);
    let dict = widget.as_dict();
    let widget_da = dict.and_then(|d| d.get(b"DA")).and_then(|o| with_object(cos, o, |o| o.as_string().map(|s| s.to_text())));
    let da = pdfcraft_forms::appearance::parse_da(widget_da.as_deref().unwrap_or(&f.da));
    let mut field = pdfcraft_export::Field {
        name: f.name.clone(),
        rect: visible(w.rect),
        size: da.size * unit,
        font: dr_base_font(cos, &da.font),
        read_only: f.has(flags::READ_ONLY) || w.read_only,
        color: da_colour(cos, &da.color),
        alignment: dict.and_then(|d| d.get(b"Q")).and_then(|o| with_object(cos, o, pdfcraft_cos::Object::as_int)).unwrap_or(f.quadding).clamp(0, 2)
            as u8,
        round: appearance.filter(|look| look.bounds.is_some()).map_or(w.round, |look| look.round),
        kind,
        border,
        background,
    };
    if field.size <= 0.0 || !field.size.is_finite() {
        field.size = export_auto_size(&field);
    }
    Some(field)
}

/// Fit automatic values before handing them to Word, using the PDF appearance's sizing path.
/// Standard fonts use their metrics (Word substitutes compatible families); other families
/// keep the existing Helvetica/CJK approximation, since their Word substitution isn't known.
fn export_auto_size(field: &pdfcraft_export::Field) -> f64 {
    field.auto_size()
}

/// Only widgets selected for export contribute to the cost of a button field.
#[derive(Default)]
struct ButtonNeeds {
    max_state_bytes: usize,
    needs_value: bool,
}

impl ButtonNeeds {
    fn include(&mut self, w: &pdfcraft_forms::Widget) {
        if let Some(on) = &w.on_state {
            self.max_state_bytes = self.max_state_bytes.max(on.len());
            self.needs_value |= w.state.is_none();
        }
    }
}

/// Preparation shared by all widgets of one field.
struct FieldPreparation<'a> {
    shown: Vec<&'a str>,
    text: Option<String>,
    button_values: HashSet<&'a str>,
    bytes: Option<usize>,
    buttons: usize,
}

impl FieldPreparation<'_> {
    /// Prefer the state the viewer draws (`/AS`). Only a widget without it needs the
    /// field value, usually a single name, sometimes an array shared by many buttons.
    fn button_on(&self, f: &pdfcraft_forms::Field, w: &pdfcraft_forms::Widget) -> bool {
        let Some(on) = w.on_state.as_deref() else { return false };
        match w.state.as_deref() {
            Some(state) => state == on,
            None => match f.value.as_slice() {
                [] => false,
                [value] => value == on,
                _ => self.button_values.contains(on),
            },
        }
    }
}

#[cfg(test)]
fn field_preparation(f: &pdfcraft_forms::Field) -> FieldPreparation<'_> {
    field_preparation_within(f, &mut { MAX_EXPORT_FIELD_BYTES })
}

#[cfg(test)]
fn field_preparation_within<'a>(f: &'a pdfcraft_forms::Field, budget: &mut usize) -> FieldPreparation<'a> {
    let mut buttons = ButtonNeeds::default();
    for w in &f.widgets {
        buttons.include(w);
    }
    prepare_selected_field(f, buttons, budget)
}

fn prepare_selected_field<'a>(f: &'a pdfcraft_forms::Field, buttons: ButtonNeeds, budget: &mut usize) -> FieldPreparation<'a> {
    let mut shown = Vec::new();
    let mut text = None;
    let mut button_values = HashSet::new();
    let bytes = (|| {
        let choice = matches!(f.kind, pdfcraft_forms::FieldKind::Combo | pdfcraft_forms::FieldKind::List);
        let mut retained = std::mem::size_of::<FieldPreparation<'_>>().checked_add(64)?.checked_add(if choice {
            f.value.len().checked_mul(std::mem::size_of::<&str>())?
        } else {
            0
        })?;
        let scratch = if choice { f.options.len().checked_mul(64)? } else { 0 };
        // Bound both the retained selected-value references and the temporary lookup before
        // allocating either. All fields share the same remaining preparation/output budget.
        if retained.checked_add(scratch)? > *budget {
            return None;
        }
        let cap = |n: usize| (n <= *budget).then_some(n);
        let mut bytes = cap(std::mem::size_of::<pdfcraft_export::Field>().checked_add(f.name.len())?.checked_add(MAX_FONT_NAME_CHARS * 4)?)?;
        match f.kind {
            pdfcraft_forms::FieldKind::Text => {
                if let [value] = f.value.as_slice()
                    && f.actions.format != pdfcraft_forms::af::Format::None
                {
                    use pdfcraft_forms::af::Format;
                    let format_bytes = match &f.actions.format {
                        Format::Number { currency, .. } => currency.len(),
                        Format::Date(fmt) | Format::Time(fmt) | Format::Mask(fmt) => fmt.len(),
                        _ => 0,
                    };
                    // Formatting can expand currency, masks and localized dates. Bound its
                    // scratch before allocating, then charge the retained representation once.
                    let scratch = value.len().checked_add(format_bytes)?.checked_mul(64)?.checked_add(1024)?;
                    if retained.checked_add(scratch)? > *budget {
                        return None;
                    }
                    let formatted = f.actions.format_value(value);
                    retained = retained.checked_add(formatted.len())?;
                    bytes = cap(bytes.checked_add(formatted.len())?)?;
                    text = Some(formatted);
                } else {
                    bytes = f.value.iter().try_fold(bytes, |n, v| cap(n.checked_add(v.len())?))?;
                }
            }
            pdfcraft_forms::FieldKind::Combo | pdfcraft_forms::FieldKind::List => {
                bytes =
                    f.options.iter().try_fold(bytes, |n, (_, text)| cap(n.checked_add(std::mem::size_of::<String>())?.checked_add(text.len())?))?;
                // Prefer /I for single-selection lists with duplicate export values, then
                // fall back to the first matching export value for unmatched selections.
                let mut options = HashMap::new();
                for (value, text) in &f.options {
                    options.entry(value.as_str()).or_insert(text.as_str());
                }
                for value in &f.value {
                    let selected = if f.value.len() == 1 {
                        f.selected.first().and_then(|i| f.options.get(*i)).filter(|(export, _)| export == value).map(|(_, shown)| shown.as_str())
                    } else {
                        None
                    };
                    let text = selected.or_else(|| options.get(value.as_str()).copied()).unwrap_or(value.as_str());
                    bytes = cap(bytes.checked_add(text.len())?.checked_add(2)?)?;
                    shown.push(text);
                }
            }
            pdfcraft_forms::FieldKind::CheckBox | pdfcraft_forms::FieldKind::Radio => {
                if f.kind == pdfcraft_forms::FieldKind::CheckBox {
                    // Different widgets may export different state names; every copy is bounded.
                    bytes = cap(bytes.checked_add(buttons.max_state_bytes)?)?;
                }
                if f.value.len() > 1 && buttons.needs_value {
                    // Bound the borrowed names and hash table before indexing /V once.
                    retained = cap(retained.checked_add(f.value.len().checked_mul(64)?)?)?;
                    button_values = f.value.iter().map(String::as_str).collect();
                }
            }
            _ => {}
        }
        *budget = budget.checked_sub(retained)?;
        Some(bytes)
    })();
    if bytes.is_none() {
        shown.clear();
        text = None;
    }
    FieldPreparation { shown, text, button_values, bytes, buttons: 0 }
}

#[cfg(test)]
fn prepared_field_bytes(f: &pdfcraft_forms::Field) -> Option<usize> {
    let mut remaining = MAX_EXPORT_FIELD_BYTES;
    let prepared = field_preparation_within(f, &mut remaining);
    prepared.bytes?.checked_add(MAX_EXPORT_FIELD_BYTES - remaining)
}

/// Unsupported values are filtered before any choice index or selected-value array is built.
fn supported_widget(f: &pdfcraft_forms::Field, w: &pdfcraft_forms::Widget, pages: &[pdfcraft_render::PageInfo]) -> bool {
    use pdfcraft_forms::{FieldKind, flags};
    let Some(page) = w.page.and_then(|p| pages.get(p)) else { return false };
    let text = matches!(f.kind, FieldKind::Text | FieldKind::Combo | FieldKind::List);
    !(f.kind == FieldKind::Text && f.has(flags::PASSWORD)
        || f.kind == FieldKind::List && f.has(flags::MULTI_SELECT)
        || text && (w.rotation - i64::from(page.rotation)).rem_euclid(360) != 0)
}

/// The widget must intersect a real page's visible crop before its coordinates are clamped
/// into Word's positive page space. Off-crop controls must not reappear at the page edge.
/// A widget its flags show can still be on a layer that is off: the export asks
/// [`pdfcraft_edit::ArtworkReader::annotations_shown`] for those that pass here.
fn visible_widget(w: &pdfcraft_forms::Widget, pages: &[pdfcraft_render::PageInfo]) -> bool {
    let Some(info) = w.page.and_then(|p| pages.get(p)) else { return false };
    let c = info.crop.map(f64::from);
    let r = w.rect;
    !w.hidden && r.iter().all(|n| n.is_finite()) && r[0] < r[2] && r[1] < r[3] && r[0] < c[2] && r[2] > c[0] && r[1] < c[3] && r[3] > c[1]
}

/// The base font of the form's default resource font `name` (a field's `/DA` font, `Helv` for
/// `/Helvetica` say), or empty when the form has no such font; at most [`MAX_FONT_NAME_CHARS`]
/// characters of it.
fn dr_base_font(cos: &pdfcraft_cos::Document, name: &str) -> String {
    let base = || {
        let dr = cos.dict(pdfcraft_forms::acroform(cos)?.get(b"DR")?)?;
        let font = cos.dict(cos.dict(dr.get(b"Font")?)?.get(name.as_bytes())?)?;
        font.name(b"BaseFont").map(|n| String::from_utf8_lossy(n).chars().take(MAX_FONT_NAME_CHARS).collect())
    };
    base().unwrap_or_default()
}

/// How much of a base font's name an exported field keeps: any real font's name, and a hostile
/// one can't grow each field.
const MAX_FONT_NAME_CHARS: usize = 127;

/// parse_da has already selected the last supported colour operation.
fn da_colour(cos: &pdfcraft_cos::Document, colour: &str) -> [f64; 3] {
    let values: Vec<_> = colour.split_whitespace().take(4).filter_map(|n| n.parse::<f64>().ok().map(pdfcraft_cos::Object::Real)).collect();
    mk_colour(cos, Some(&pdfcraft_cos::Object::Array(values))).unwrap_or([0.0; 3])
}

/// Inspect direct objects in place; resolving a direct dictionary/array would copy it.
fn with_object<T>(cos: &pdfcraft_cos::Document, o: &pdfcraft_cos::Object, read: impl FnOnce(&pdfcraft_cos::Object) -> T) -> T {
    if matches!(o, pdfcraft_cos::Object::Ref(_)) { read(&cos.resolve(o)) } else { read(o) }
}

/// A colour array of `/MK` (ISO 32000-2 Table 192): none (transparent), gray, RGB or CMYK
/// components, as plain sRGB; `None` for none or anything else.
fn mk_colour(cos: &pdfcraft_cos::Document, o: Option<&pdfcraft_cos::Object>) -> Option<[f64; 3]> {
    with_object(cos, o?, |o| {
        let a = o.as_array()?;
        // Reject hostile arrays before copying or resolving any of their components.
        if !matches!(a.len(), 1 | 3 | 4) {
            return None;
        }
        let mut values = [0.0; 4];
        for (dest, source) in values.iter_mut().zip(a) {
            let value = with_object(cos, source, pdfcraft_cos::Object::as_f64)?;
            *dest = if value.is_finite() { value.clamp(0.0, 1.0) } else { 0.0 };
        }
        let [a0, a1, a2, a3] = values;
        match a.len() {
            1 => Some([a0; 3]),
            3 => Some([a0, a1, a2]),
            4 => Some([(1.0 - a0) * (1.0 - a3), (1.0 - a1) * (1.0 - a3), (1.0 - a2) * (1.0 - a3)]),
            _ => None,
        }
    })
}

/// Most bytes of a widget's appearance read to tell whether it is drawn round.
const MAX_LOOK_BYTES: usize = 64 * 1024;

/// Most bytes of appearances one export reads to tell widgets' shapes, all widgets together.
const MAX_LOOKS_BYTES: usize = 16 << 20;

/// What the appearances an export has read say about their widgets' shapes, by appearance stream
/// (thousands of check boxes share two), and how many more bytes it may read: past
/// [`MAX_LOOKS_BYTES`] a widget's shape is the form reader's.
struct Looks<'a> {
    artwork: pdfcraft_edit::ArtworkReader<'a>,
    /// Per stream: drawn round or not, or `None` for one that draws nothing (or wasn't read).
    shapes: HashMap<ObjRef, Option<AppearanceLook>>,
    bytes: usize,
}

impl<'a> Looks<'a> {
    fn new(cos: &'a pdfcraft_cos::Document) -> Self {
        Self::within(cos, MAX_LOOKS_BYTES)
    }

    /// Looks that read at most `bytes` bytes of appearances.
    fn within(cos: &'a pdfcraft_cos::Document, bytes: usize) -> Self {
        Looks { artwork: pdfcraft_edit::ArtworkReader::new(cos), shapes: HashMap::new(), bytes }
    }

    /// Whether appearance stream `r` draws a round shape, `None` when it draws nothing, can't be
    /// read, or is past what the export may read; each stream is read once.
    fn shape(&mut self, cos: &pdfcraft_cos::Document, r: ObjRef) -> Option<AppearanceLook> {
        if let Some(shape) = self.shapes.get(&r) {
            return *shape;
        }
        let shape = if self.bytes == 0 {
            None
        } else {
            let limit = MAX_LOOK_BYTES.min(self.bytes);
            let stream = cos.resolve(&pdfcraft_cos::Object::Ref(r));
            let data = match &*stream {
                pdfcraft_cos::Object::Stream(s) => s.decoded_within(limit).ok(),
                _ => None,
            };
            // A stream that couldn't be read within the limit cost the limit.
            self.bytes = self.bytes.saturating_sub(data.as_ref().map_or(limit, Vec::len));
            data.and_then(|data| {
                let dict = stream.as_dict()?;
                let resources = dict.get(b"Resources").and_then(|r| cos.dict(r)).unwrap_or_default();
                let bbox = dict.get(b"BBox").and_then(|o| {
                    with_object(cos, o, |o| {
                        let [a, b, c, d] = o.as_array()?.as_slice() else { return None };
                        let number = |n| with_object(cos, n, pdfcraft_cos::Object::as_f64).filter(|v| v.is_finite());
                        let (x0, y0, x1, y1) = (number(a)?, number(b)?, number(c)?, number(d)?);
                        Some([x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)])
                    })
                });
                let shapes = self.artwork.reading_shape_ops_in(&pdfcraft_content::parse(&data).ops, &resources, bbox);
                (!shapes.truncated).then(|| {
                    let mut look = appearance_look(&shapes.shapes);
                    if let Some(bbox) = bbox {
                        // Only an outer rectangular fill is a field background, not a selected
                        // dot, check mark or compound fill with holes. Later full fills win.
                        look.background = shapes
                            .shapes
                            .iter()
                            .filter_map(|shape| {
                                let [path] = shape.subpaths.as_slice() else { return None };
                                let color = shape.fill?;
                                let b = shape.bounds;
                                let outer = b.iter().zip(bbox).all(|(a, b)| (*a - b).abs() <= 1.0);
                                (outer && traces_box(&path.points, b)).then_some(color)
                            })
                            .next_back();
                        let matrix = dict.get(b"Matrix").and_then(|o| {
                            with_object(cos, o, |o| {
                                let [a, b, c, d, e, f] = o.as_array()?.as_slice() else { return None };
                                Some([a.as_f64()?, b.as_f64()?, c.as_f64()?, d.as_f64()?, e.as_f64()?, f.as_f64()?])
                            })
                        });
                        look.frame = appearance_frame(bbox, matrix.unwrap_or([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]));
                    }
                    look
                })
            })
        };
        self.shapes.insert(r, shape);
        shape
    }
}

#[derive(Clone, Copy, Default)]
struct AppearanceLook {
    round: bool,
    border: Option<pdfcraft_edit::Stroke>,
    background: Option<[f64; 3]>,
    bounds: Option<[f64; 4]>,
    /// The size of the box a viewer fits to the widget's rectangle (the stream's `/BBox` through
    /// its `/Matrix`), and the linear part of that matrix, before the fit.
    frame: Option<([f64; 2], [f64; 4])>,
}

/// [`AppearanceLook::frame`] of an appearance with this `/BBox` and `/Matrix`; `None` for a box
/// or matrix of no size, or of numbers that aren't finite.
fn appearance_frame(bbox: [f64; 4], m: [f64; 6]) -> Option<([f64; 2], [f64; 4])> {
    let corners = [[bbox[0], bbox[1]], [bbox[2], bbox[1]], [bbox[2], bbox[3]], [bbox[0], bbox[3]]]
        .map(|[x, y]| [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]]);
    let size = |axis: usize| {
        let (low, high) = corners.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), p| (low.min(p[axis]), high.max(p[axis])));
        high - low
    };
    let (width, height, area) = (size(0), size(1), (m[0] * m[3] - m[1] * m[2]).abs());
    [width, height, area].iter().all(|n| n.is_finite() && *n > 0.0).then_some(([width, height], [m[0], m[1], m[2], m[3]]))
}

/// Whether `points` trace the sides of the axis-aligned box `b` once, corner to corner: four
/// points, or five with the last back on the first. Points that only touch every corner (a bow
/// tie, a side drawn twice) fill part of the box, not all of it.
fn traces_box(points: &[[f64; 2]], b: [f64; 4]) -> bool {
    let same = |p: [f64; 2], q: [f64; 2]| (p[0] - q[0]).abs().max((p[1] - q[1]).abs()) < 0.01;
    let path = match points {
        [p, q, r, s] => [*p, *q, *r, *s],
        [p, q, r, s, back] if same(*p, *back) => [*p, *q, *r, *s],
        _ => return false,
    };
    [[b[0], b[1]], [b[2], b[1]], [b[2], b[3]], [b[0], b[3]]].iter().all(|corner| path.iter().any(|p| same(*p, *corner)))
        && path.iter().zip(path.iter().cycle().skip(1)).all(|(p, q)| (p[0] - q[0]).abs() < 0.01 || (p[1] - q[1]).abs() < 0.01)
}

/// Prefer the largest closed stroked boundary. Curves in a check mark or the
/// corners of a rounded rectangle do not turn the widget into an ellipse.
fn appearance_look(shapes: &[pdfcraft_edit::PageShape]) -> AppearanceLook {
    let mut result = AppearanceLook::default();
    let mut largest = (false, 0.0, false);
    for shape in shapes {
        for path in &shape.subpaths {
            let mut bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
            for p in &path.points {
                bounds = [bounds[0].min(p[0]), bounds[1].min(p[1]), bounds[2].max(p[0]), bounds[3].max(p[1])];
            }
            let width = bounds[2] - bounds[0];
            let height = bounds[3] - bounds[1];
            let area = width * height;
            if !area.is_finite() || width <= 0.0 || height <= 0.0 {
                continue;
            }
            let closed =
                path.closed || path.points.first().zip(path.points.last()).is_some_and(|(a, b)| (a[0] - b[0]).abs().max((a[1] - b[1]).abs()) < 0.01);
            let round = closed
                && path.points.len() >= 8
                && path.points.iter().all(|p| {
                    let x = (2.0 * p[0] - bounds[0] - bounds[2]) / width;
                    let y = (2.0 * p[1] - bounds[1] - bounds[3]) / height;
                    (x * x + y * y - 1.0).abs() < 0.12
                });
            let border = shape.stroke.filter(|_| closed);
            let rank = (border.is_some(), area, !round);
            if rank > largest {
                largest = rank;
                result.round = round;
                result.border = border;
                result.bounds = Some(bounds);
            }
        }
    }
    result
}

#[cfg(test)]
fn appearance_round(ops: &[pdfcraft_content::Op]) -> bool {
    let shapes = pdfcraft_edit::reading_shape_ops(&pdfcraft_cos::Document::new_empty(), ops, &pdfcraft_cos::Dict::new());
    appearance_look(&shapes.shapes).round
}

fn widget_appearance(cos: &pdfcraft_cos::Document, w: &pdfcraft_forms::Widget, looks: &mut Looks) -> Option<AppearanceLook> {
    let widget = cos.get(w.obj);
    let d = widget.as_dict()?;
    let shown = with_object(cos, d.get(b"AP")?, |ap| {
        let n = ap.as_dict()?.get(b"N")?;
        with_object(cos, n, |normal| match normal {
            pdfcraft_cos::Object::Dict(states) => {
                w.state.as_ref().and_then(|state| states.get(&pdfcraft_forms::name_bytes(state))).and_then(pdfcraft_cos::Object::as_ref)
            }
            _ => n.as_ref(),
        })
    })?;
    looks.shape(cos, shown)
}

#[cfg(test)]
fn widget_round(cos: &pdfcraft_cos::Document, w: &pdfcraft_forms::Widget, looks: &mut Looks) -> bool {
    widget_appearance(cos, w, looks).filter(|look| look.bounds.is_some()).map_or(w.round, |appearance| appearance.round)
}

/// The border and background a PDF viewer draws for a widget: `/MK /BC` in `/BS /W` points
/// (1 by default; dashed for `/S /D`) and `/MK /BG`. The exporter draws round boundaries
/// as ellipses; a border of no width remains absent.
fn widget_look(cos: &pdfcraft_cos::Document, w: &pdfcraft_forms::Widget) -> (Option<pdfcraft_export::Stroke>, Option<[f64; 3]>) {
    let widget = cos.get(w.obj);
    let Some(d) = widget.as_dict() else { return (None, None) };
    let Some(mk) = d.get(b"MK") else { return (None, None) };
    let (width, dashed) = if let Some(bs) = d.get(b"BS") {
        with_object(cos, bs, |bs| {
            let bs = bs.as_dict();
            (
                bs.and_then(|b| b.get(b"W")).and_then(|o| with_object(cos, o, pdfcraft_cos::Object::as_f64)),
                bs.is_some_and(|b| b.name(b"S") == Some(b"D")),
            )
        })
    } else {
        (
            d.get(b"Border")
                .and_then(|o| with_object(cos, o, |o| o.as_array()?.get(2).and_then(|w| with_object(cos, w, pdfcraft_cos::Object::as_f64)))),
            false,
        )
    };
    let width = width.filter(|w| w.is_finite()).unwrap_or(1.0);
    with_object(cos, mk, |mk| {
        let Some(mk) = mk.as_dict() else { return (None, None) };
        let border = mk_colour(cos, mk.get(b"BC")).filter(|_| width > 0.0).map(|color| pdfcraft_export::Stroke { color, width, dashed });
        (border, mk_colour(cos, mk.get(b"BG")))
    })
}

/// The HTML writer embeds a picture's bytes as they are, with no transform of its own (simple HTML
/// has no CSS). Apply its image flips to bounded pixels once per shared image and
/// orientation, retaining PNG alpha, and report images that cannot be prepared.
fn upright_html_images(pages: &mut [pdfcraft_export::Page], dropped: &mut Vec<usize>, work: &mut pdfcraft_cos::ImageBudget) {
    upright_html_images_within(pages, dropped, work, MAX_EXPORT_IMAGE_BYTES);
}

fn upright_html_images_within(pages: &mut [pdfcraft_export::Page], dropped: &mut Vec<usize>, work: &mut pdfcraft_cos::ImageBudget, limit: usize) {
    use image::ImageDecoder as _;
    let mut cache = HashMap::<_, Option<Arc<[u8]>>>::new();
    let mut bytes_left = limit;
    for (page, p) in pages.iter_mut().enumerate() {
        p.images.retain_mut(|im| {
            let (horizontal, vertical) = im.upright_flips();
            // All source buffers predate this pass. Shared Arc addresses identify repeated
            // placements; no new source image is added during the pass.
            let key = (im.bytes.as_ptr() as usize, horizontal, vertical);
            let pixels = cache.entry(key).or_insert_with(|| {
                if !horizontal && !vertical {
                    return Some(im.bytes.clone());
                }
                let format = if im.ext == "jpg" { image::ImageFormat::Jpeg } else { image::ImageFormat::Png };
                let mut reader = image::ImageReader::with_format(std::io::Cursor::new(&im.bytes), format);
                let mut limits = image::Limits::default();
                limits.max_alloc = Some(64 << 20);
                limits.max_image_width = Some(16_384);
                limits.max_image_height = Some(16_384);
                reader.limits(limits);
                let decoder = reader.into_decoder().ok()?;
                let samples = decoder.total_bytes();
                let (width, height) = decoder.dimensions();
                let rgba_bytes = u64::from(width).checked_mul(u64::from(height))?.checked_mul(4)?;
                // Grayscale/RGB samples can fit while the RGBA conversion would exceed the cap.
                if samples > 64 << 20 || rgba_bytes > 64 << 20 {
                    return None;
                }
                let paid = if im.ext == "jpg" { work.pay_jpeg(samples, &im.bytes) } else { work.pay_pixels(samples) };
                let paid = paid && work.pay_pixels(rgba_bytes.saturating_mul(2));
                if !paid {
                    return None;
                }
                let mut rgba = image::DynamicImage::from_decoder(decoder).ok()?.into_rgba8();
                if horizontal {
                    image::imageops::flip_horizontal_in_place(&mut rgba);
                }
                if vertical {
                    image::imageops::flip_vertical_in_place(&mut rgba);
                }
                let mut output = std::io::Cursor::new(Vec::new());
                rgba.write_to(&mut output, image::ImageFormat::Png).ok()?;
                let bytes = output.into_inner();
                Some(Arc::from(bytes))
            });
            match pixels {
                Some(bytes) if bytes.len() <= bytes_left => {
                    // HTML embeds every placement, even when preparation shares its buffer.
                    bytes_left -= bytes.len();
                    im.bytes = bytes.clone();
                    if horizontal || vertical {
                        im.ext = "png";
                    }
                    im.flip = false;
                    im.rotation = 0.0;
                    true
                }
                _ => {
                    dropped.push(page);
                    false
                }
            }
        });
    }
}

impl crate::Document {
    /// The pages as paragraphs and images (for Word, HTML and RTF export), including what
    /// form XObjects draw.
    pub fn export_pages(&self) -> Vec<pdfcraft_export::Page> {
        self.export_pages_checked(true, MAX_EXPORT_IMAGE_BYTES).0
    }

    /// [`Self::export_pages`], and the pages whose forms were left partly unread or whose
    /// pictures went past `image_budget` bytes ([`OfficeExport::truncated_pages`]). Without
    /// `images` no picture is prepared.
    pub(crate) fn export_pages_checked(&self, images: bool, image_budget: usize) -> (Vec<pdfcraft_export::Page>, Vec<usize>) {
        let Some(editor) = self.editor.as_ref() else { return (Vec::new(), Vec::new()) };
        self.export_pages_within(images, image_budget, &mut pdfcraft_cos::ImageBudget::new(&editor.cos))
    }

    /// [`Self::export_pages_checked`], its pictures decoded within `image_work`, which is shared
    /// by the whole export: a picture past it is left out like one past `image_budget`.
    pub(crate) fn export_pages_within(
        &self,
        images: bool,
        image_budget: usize,
        image_work: &mut pdfcraft_cos::ImageBudget,
    ) -> (Vec<pdfcraft_export::Page>, Vec<usize>) {
        self.export_pages_with(images, image_budget, image_work, true, MAX_EXPORT_SHAPE_POINTS, MAX_EXPORT_FIELD_BYTES)
    }

    /// [`Self::export_pages_within`]; with `art` also the vector paths and form fields, which
    /// only Word uses (a limit that cuts the paths short truncates the page too).
    fn export_pages_with(
        &self,
        images: bool,
        image_budget: usize,
        image_work: &mut pdfcraft_cos::ImageBudget,
        art: bool,
        mut shape_points: usize,
        mut field_bytes: usize,
    ) -> (Vec<pdfcraft_export::Page>, Vec<usize>) {
        let Some(cos) = self.editor.as_ref().map(|e| &e.cos) else { return (Vec::new(), Vec::new()) };
        let mut truncated = Vec::new();
        // Each image object is encoded once and shared by every place that draws it.
        let mut encoded: HashMap<ObjRef, PreparedImage> = HashMap::new();
        let mut image_bytes = image_budget;
        // What widgets' appearances say about their shapes, read once per stream for the export.
        let mut looks = Looks::new(cos);
        // Form fields by page (0-based), read once: Word keeps them as content controls.
        let mut fields_by_page: HashMap<usize, Vec<(usize, &pdfcraft_forms::Field, &pdfcraft_forms::Widget)>> = HashMap::new();
        // The session refreshes this model on edit/undo/redo. Reading the form again would
        // duplicate large shared PDF values before any preparation budget could reject them.
        let fields: &[pdfcraft_forms::Field] = if art { &self.form } else { &[] };
        let mut fields_cut = std::collections::HashSet::new();
        // First select at most a page's limit in tab order. Rejected widgets must not consume
        // shared preparation bytes, and a field repeated on an eligible page still survives.
        type WidgetSlot = (usize, usize, usize);
        let mut eligible: HashMap<usize, std::collections::BinaryHeap<WidgetSlot>> = HashMap::new();
        let candidates: Vec<(usize, &pdfcraft_forms::Field, usize, &pdfcraft_forms::Widget)> = fields
            .iter()
            .enumerate()
            .filter(|(_, f)| !matches!(f.kind, pdfcraft_forms::FieldKind::PushButton | pdfcraft_forms::FieldKind::Signature))
            .flat_map(|(index, f)| {
                f.widgets.iter().enumerate().filter(|(_, w)| visible_widget(w, &self.info.pages)).map(move |(widget, w)| (index, f, widget, w))
            })
            .collect();
        // A widget on a layer the default configuration turns off is not on the page a reader
        // sees: neither it nor its value is exported. One whose layers can't be worked out
        // within the budget is left out too, and its page listed.
        let shown = looks.artwork.annotations_shown(candidates.iter().map(|(_, _, _, w)| w.obj));
        for ((index, f, widget, w), shown) in candidates.into_iter().zip(shown) {
            let Some(page) = w.page else { continue };
            match shown {
                Some(true) => {}
                Some(false) => continue,
                None => {
                    fields_cut.insert(page);
                    continue;
                }
            }
            if !supported_widget(f, w, &self.info.pages) {
                fields_cut.insert(page);
                continue;
            }
            let heap = eligible.entry(page).or_default();
            heap.push((w.tab, index, widget));
            if heap.len() > pdfcraft_export::MAX_DOCX_PAGE_SHAPES {
                heap.pop();
                fields_cut.insert(page);
            }
        }
        let mut selected = std::collections::BTreeMap::<usize, ButtonNeeds>::new();
        for (page, heap) in eligible {
            for (_, field, widget) in heap.into_sorted_vec() {
                if let Some(f) = fields.get(field)
                    && let Some(w) = f.widgets.get(widget)
                {
                    fields_by_page.entry(page).or_default().push((field, f, w));
                    selected.entry(field).or_default().include(w);
                }
            }
        }
        let mut prepared = HashMap::new();
        for (index, buttons) in selected {
            let Some(f) = fields.get(index) else { continue };
            let preparation = prepare_selected_field(f, buttons, &mut field_bytes);
            if preparation.bytes.is_some() {
                prepared.insert(index, preparation);
            }
        }
        // Which of a page's selected widgets the shared byte budget still holds, page by page as
        // they are written. A radio group has as many buttons as the export keeps of it, so
        // they are counted only among those.
        let mut kept: HashMap<usize, Vec<bool>> = HashMap::new();
        let mut in_order: Vec<usize> = fields_by_page.keys().copied().collect();
        in_order.sort_unstable();
        for page in in_order {
            let Some(on_page) = fields_by_page.get(&page) else { continue };
            let fits: Vec<bool> = on_page
                .iter()
                .take(pdfcraft_export::MAX_DOCX_PAGE_SHAPES)
                .map(|(index, _, _)| {
                    let remaining = prepared.get(index).and_then(|preparation| preparation.bytes).and_then(|bytes| field_bytes.checked_sub(bytes));
                    if let Some(remaining) = remaining {
                        field_bytes = remaining;
                    }
                    remaining.is_some()
                })
                .collect();
            for ((index, _, _), _) in on_page.iter().zip(&fits).filter(|(_, fits)| **fits) {
                if let Some(preparation) = prepared.get_mut(index) {
                    preparation.buttons += 1;
                }
            }
            kept.insert(page, fits);
        }
        let pages = self
            .info
            .pages
            .iter()
            .enumerate()
            .map(|(i, info)| {
                // Export uses the visible page in points, y up. Raw PDF coordinates include
                // CropBox offsets and precede /Rotate and /UserUnit.
                let visible_rect = |r: [f64; 4]| {
                    let a = info.user_to_view(r[0] as f32, r[1] as f32);
                    let b = info.user_to_view(r[2] as f32, r[3] as f32);
                    [a[0].min(b[0]) as f64, (info.height - a[1].max(b[1])) as f64, a[0].max(b[0]) as f64, (info.height - a[1].min(b[1])) as f64]
                };
                let unit = display_unit(info);
                // Word also places a positioned page's text line by line. A page whose text can't be
                // read at all (its content is past the decode budget) lost it, and is listed.
                let unread = || pdfcraft_edit::ReadingBlocks { truncated: true, ..Default::default() };
                let (reading, lines) = if art {
                    pdfcraft_edit::reading_blocks_and_lines_checked(cos, i).unwrap_or_else(|_| (unread(), Vec::new()))
                } else {
                    (pdfcraft_edit::reading_blocks_checked(cos, i).unwrap_or_else(|_| unread()), Vec::new())
                };
                let forms_unread = reading.truncated;
                let to_block = |b: pdfcraft_edit::TextBlock| {
                    let (bold, italic) = weight_and_slant(&b.base_font);
                    // `text` is trimmed; the editor text keeps the source's own spaces.
                    let space_around = [b.editor_text.starts_with(char::is_whitespace), b.editor_text.ends_with(char::is_whitespace)];
                    pdfcraft_export::Block {
                        space_around,
                        invisible: b.invisible,
                        font: pdfcraft_edit::strip_subset_tag(&b.base_font).chars().take(MAX_FONT_NAME_CHARS).collect(),
                        text: b.text,
                        rect: visible_rect(b.rect),
                        size: b.size * unit,
                        bold,
                        italic,
                        color: b.color,
                        rotation: (b.rotation - f64::from(info.rotation) + 180.0).rem_euclid(360.0) - 180.0,
                    }
                };
                let blocks = reading.blocks.into_iter().filter(|b| !b.text.trim().is_empty()).map(to_block).collect();
                let lines = lines.into_iter().filter(|b| !b.text.trim().is_empty()).map(to_block).collect();
                let placed = if images { pdfcraft_edit::reading_images(cos, i).unwrap_or_default() } else { Vec::new() };
                let mut over_budget = false;
                let mut paint_order = Vec::new();
                let mut image_index = 0usize;
                let images = placed
                    .iter()
                    .filter_map(|im| {
                        let object = im.object?;
                        let prepared = encoded.entry(object).or_insert_with(|| {
                            let refused = image_work.refused();
                            let (ext, bytes) =
                                pdfcraft_create::image_file_within(cos, object, &mut *image_work).map_err(|_| image_work.refused() > refused)?;
                            image_bytes = image_bytes.checked_sub(bytes.len()).ok_or(true)?;
                            Ok((if ext == "jpg" { "jpg" } else { "png" }, Arc::from(bytes)))
                        });
                        over_budget |= matches!(prepared, Err(true));
                        let (ext, bytes) = prepared.clone().ok()?;
                        paint_order.push((im.paint_order.clone(), pdfcraft_export::Paint::Image(image_index)));
                        image_index += 1;
                        Some(pdfcraft_export::Image {
                            ext,
                            bytes,
                            rect: visible_rect(im.rect),
                            size: [im.matrix[0].hypot(im.matrix[1]) * unit, im.matrix[2].hypot(im.matrix[3]) * unit],
                            rotation: im.matrix[1].atan2(im.matrix[0]).to_degrees() - f64::from(info.rotation),
                            // A page's /Rotate turns the page; only the placement can mirror it.
                            flip: im.matrix[0] * im.matrix[3] - im.matrix[1] * im.matrix[2] < 0.0,
                        })
                    })
                    .collect();
                // A page whose paths can't be read at all (its content is past the decode budget)
                // lost them as surely as one cut short.
                let art_read = if art {
                    looks.artwork.reading_shapes(i).unwrap_or_else(|_| pdfcraft_edit::ReadingShapes { truncated: true, ..Default::default() })
                } else {
                    pdfcraft_edit::ReadingShapes::default()
                };
                // Paths left unread matter only to a page Word positions; the writer decides that.
                let art_truncated = art_read.truncated;
                if forms_unread || over_budget {
                    truncated.push(i);
                }
                // The page colour (Edit a PDF ▸ Background, a producer's page fill) for formats that keep one.
                let background = looks.artwork.page_background(i).ok().flatten();
                // Points on the visible page, y up (as the text and image boxes above).
                let visible_point = |p: [f64; 2]| {
                    let v = info.user_to_view(p[0] as f32, p[1] as f32);
                    [f64::from(v[0]), f64::from(info.height - v[1])]
                };
                let shapes = art_read
                    .shapes
                    .into_iter()
                    .enumerate()
                    .map(|(index, s)| {
                        paint_order.push((s.paint_order, pdfcraft_export::Paint::Shape(index)));
                        pdfcraft_export::Shape {
                            even_odd: s.even_odd,
                            paths: s.subpaths.into_iter().map(|p| (p.points.into_iter().map(visible_point).collect(), p.closed)).collect(),
                            stroke: s.stroke.map(|st| pdfcraft_export::Stroke { color: st.color, width: st.width * unit, dashed: st.dashed }),
                            fill: s.fill,
                        }
                    })
                    .collect();
                // A Word page holds at most MAX_DOCX_PAGE_SHAPES fields: the rest aren't prepared
                // (nor their appearances read), and the page is listed as cut short.
                let mut fields_truncated = fields_cut.contains(&i);
                let fields = fields_by_page.get(&i).map_or_else(Vec::new, |on_page| {
                    if on_page.len() > pdfcraft_export::MAX_DOCX_PAGE_SHAPES {
                        fields_truncated = true;
                    }
                    let fits = kept.get(&i);
                    on_page
                        .iter()
                        .take(pdfcraft_export::MAX_DOCX_PAGE_SHAPES)
                        .enumerate()
                        .filter_map(|(slot, (index, f, w))| {
                            if !supported_widget(f, w, &self.info.pages) {
                                fields_truncated = true;
                                return None;
                            }
                            let fits = fits.and_then(|fits| fits.get(slot)).copied().unwrap_or(false);
                            let Some(preparation) = prepared.get(index).filter(|_| fits) else {
                                fields_truncated = true;
                                return None;
                            };
                            export_field(cos, f, w, &visible_rect, unit, &mut looks, preparation)
                        })
                        .collect()
                });
                if fields_truncated {
                    truncated.push(i);
                }
                // The ruled lines tell a drawn table from text that merely lines up (#5149).
                let rules = pdfcraft_edit::page_rules(cos, i).unwrap_or_default().into_iter().map(visible_rect).collect();
                paint_order.sort_by(|a, b| a.0.cmp(&b.0));
                let mut page = pdfcraft_export::Page {
                    paint_order: paint_order.into_iter().map(|(_, item)| item).collect(),
                    width: info.width as f64,
                    height: info.height as f64,
                    blocks,
                    images,
                    background,
                    shapes,
                    fields,
                    fields_truncated,
                    lines,
                    art_truncated,
                    art_framed: false,
                    rules,
                };
                // Drop excess artwork before accumulating another page. The reader bounds this
                // page separately; the shared limit bounds all pages retained for the writer.
                page.limit_shape_points(&mut shape_points);
                page
            })
            .collect();
        (pages, truncated)
    }

    /// The document as a Word, PowerPoint, HTML or RTF file.
    pub fn export_office(&self, format: OfficeFormat) -> Vec<u8> {
        self.export_office_checked(format).bytes
    }

    /// [`Self::export_office`], and the pages whose text it had to leave out
    /// ([`OfficeExport::truncated_pages`]).
    pub fn export_office_checked(&self, format: OfficeFormat) -> OfficeExport {
        // Markdown leaves pictures out.
        let (pages, mut truncated_pages) = match self.editor.as_ref() {
            Some(editor) => {
                let mut work = pdfcraft_cos::ImageBudget::new(&editor.cos);
                let (mut pages, mut dropped) = self.export_pages_with(
                    !matches!(format, OfficeFormat::Markdown),
                    MAX_EXPORT_IMAGE_BYTES,
                    &mut work,
                    matches!(format, OfficeFormat::Docx),
                    MAX_EXPORT_SHAPE_POINTS,
                    MAX_EXPORT_FIELD_BYTES,
                );
                // The HTML writer embeds pictures as they are: a mirror or half turn is baked into
                // their pixels here, for both of its modes.
                if matches!(format, OfficeFormat::Html | OfficeFormat::HtmlSimple) {
                    upright_html_images(&mut pages, &mut dropped, &mut work);
                }
                (pages, dropped)
            }
            None => (Vec::new(), Vec::new()),
        };
        let title = self.info.title.clone().unwrap_or_else(|| self.name.trim_end_matches(".pdf").to_string());
        // Word and HTML name the document's language (`/Lang`), so spelling is checked in it.
        let language = self.initial_view().language;
        let bytes = match format {
            OfficeFormat::Docx => {
                // The Word writer says which pages it had to cut short (shapes, points, fields, list items).
                let (bytes, dropped) = pdfcraft_export::docx_checked_with_language(&pages, &title, language.as_deref());
                truncated_pages.extend(dropped);
                truncated_pages.sort_unstable();
                truncated_pages.dedup();
                bytes
            }
            OfficeFormat::Pptx => pdfcraft_export::pptx(&pages, &title),
            OfficeFormat::Html => pdfcraft_export::html_with_language(&pages, &title, language.as_deref()).into_bytes(),
            OfficeFormat::HtmlSimple => pdfcraft_export::html_simple_with_language(&pages, &title, language.as_deref()).into_bytes(),
            OfficeFormat::Rtf => {
                let (rtf, omitted) = pdfcraft_export::rtf_with_title_checked(&pages, &title);
                truncated_pages.extend(omitted);
                truncated_pages.sort_unstable();
                truncated_pages.dedup();
                rtf.into_bytes()
            }
            OfficeFormat::Markdown => pdfcraft_export::markdown(&pages).into_bytes(),
        };
        truncated_pages.sort_unstable();
        truncated_pages.dedup();
        OfficeExport { bytes, truncated_pages }
    }
}

#[cfg(test)]
#[path = "compare_tests.rs"]
mod tests;
