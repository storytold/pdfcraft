//! Compare files: the text differences between two open documents, a report, and the
//! differences marked as comments in the newer one.

use std::collections::HashMap;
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

/// The resolution a page with nothing but drawing is pictured at in an Office export.
const DRAWN_PAGE_DPI: f64 = 150.0;

/// At most this many drawn-only pages of one export are pictured; the rest are reported as
/// incomplete.
const MAX_DRAWN_PAGES: usize = 100;

/// The resolution a drawn figure is pictured at ([`Document::picture_drawn_figures`]).
const DRAWN_FIGURE_DPI: f64 = 200.0;
/// At most this many drawn figures are pictured in one export.
const MAX_DRAWN_FIGURES: usize = 200;
/// At most this many icons of a document are pictured ([`Document::picture_drawn_icons`]).
const MAX_DRAWN_ICONS: usize = 2_000;

/// Acrobat's compare colours: replaced blue, inserted green, deleted red.
pub fn colour(kind: Kind) -> crate::Rgb {
    match kind {
        Kind::Replaced => [0.2, 0.45, 0.95],
        Kind::Inserted => [0.2, 0.75, 0.3],
        Kind::Deleted => [0.9, 0.25, 0.25],
    }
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
        let config = pdfcraft_render::RenderConfig { password: self.password.as_deref().map(Arc::from), ..Default::default() };
        let mut r = pdfcraft_render::PageRenderer::new(self.bytes.clone(), config);
        let mut out = Vec::new();
        for (page, info) in self.info.pages.iter().enumerate() {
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
        let a = self.get(old).ok_or(EditError::NoDocument)?;
        let b = self.get(new).ok_or(EditError::NoDocument)?;
        a.check_copying()?;
        b.check_copying()?;
        Ok(pdfcraft_compare::compare(&a.words(), &b.words()))
    }

    /// [`Session::compare`], keeping the changes on `pages` of `new` (0-based; empty: every page).
    pub fn compare_pages(&self, old: DocId, new: DocId, pages: &[usize]) -> Result<Comparison, EditError> {
        let mut c = self.compare(old, new)?;
        if !pages.is_empty() {
            c.changes.retain(|ch| pages.iter().any(|page| (ch.new.page..=ch.new.last_page).contains(page)));
        }
        Ok(c)
    }

    /// Visual compare: regions where page n of `new` looks different from page n of `old`
    /// (rendered at `dpi`), as (page, user-space box in `new`).
    pub fn compare_visual(&self, old: DocId, new: DocId, dpi: f32) -> Result<Vec<(usize, [f64; 4])>, EditError> {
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
            let req = pdfcraft_render::RenderRequest { page, scale, ..Default::default() };
            let (x, y) = (ra.render(req), rb.render(req));
            if x.error.is_some() || y.error.is_some() {
                continue;
            }
            let s = y.width as f32 / info.width.max(1e-3);
            for r in pdfcraft_compare::visual_regions((&y.rgba, y.width, y.height), (&x.rgba, x.width, x.height), 24) {
                let p = info.view_to_user(r[0] as f32 / s, r[1] as f32 / s);
                let q = info.view_to_user(r[2] as f32 / s, r[3] as f32 / s);
                out.push((page, [p[0].min(q[0]) as f64, p[1].min(q[1]) as f64, p[0].max(q[0]) as f64, p[1].max(q[1]) as f64]));
            }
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
        let mut edits = Vec::new();
        for ch in &c.changes {
            let color = colour(ch.kind);
            let contents = match ch.kind {
                Kind::Replaced => format!("Replaced: \"{}\" with \"{}\"", ch.old.text, ch.new.text),
                Kind::Inserted => format!("Inserted: \"{}\"", ch.new.text),
                Kind::Deleted => format!("Deleted: \"{}\"", ch.old.text),
            };
            let shape = if ch.new.rects.is_empty() {
                let Some(r) = ch.new.near else { continue };
                Shape::Note { at: [r[0], r[3]], icon: NoteIcon::Note }
            } else {
                Shape::TextMarkup {
                    kind: Markup::Highlight,
                    quads: ch.new.rects.iter().map(|r| [r[0], r[3], r[2], r[3], r[0], r[1], r[2], r[1]]).collect(),
                }
            };
            let mut style = crate::Style::default_for(&shape);
            style.color = color;
            edits.push(Edit::AddAnnotation(NewAnnotation { page: ch.new.page, shape, style, contents, author: "Compare".into() }));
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
    /// Pages (0-based) that draw forms nested deeper than [`MAX_FORM_DEPTH`] or more of them
    /// than [`MAX_FORM_VISITS`], or pictures past [`MAX_EXPORT_IMAGE_BYTES`] or past what one export
    /// may decode: export stops reading there to stay bounded on hostile files, so the text and images of those forms, or
    /// those pictures, are missing from `bytes`. RTF also lists the pages that lost a picture to
    /// its own limits (it repeats a picture's data at every placement) or one whose rotation it
    /// couldn't bake in; their other content is kept. A picture no format can encode (a JPX image,
    /// say) is left out of every format without being listed.
    pub truncated_pages: Vec<usize>,
    /// Word only: each font Word lacks that the text is set in, and whether the document embeds
    /// the PDF's program for it or why it is set in a substitute ([`pdfcraft_export::FontNote`]).
    pub fonts: Vec<pdfcraft_export::FontNote>,
}

/// Most bytes of font programs one Word export decodes to embed them.
const MAX_EXPORT_FONT_BYTES: usize = 64 << 20;
/// Most font dictionaries one Word export looks at for the programs of its text's fonts.
const MAX_EXPORT_FONT_DICTS: usize = 4096;
/// Most programs taken for one `/BaseFont`: as many as a Word export merges into one font.
const MAX_PROGRAMS_PER_FONT: usize = pdfcraft_fonts::word::MAX_PARTS;

/// The programs of the fonts `pages`' text is set in (by `/BaseFont`), as the editor reads them
/// ([`pdfcraft_fonts::pdf::embedded_sfnt_within`]), and what their descriptors say of their faces
/// ([`font_descriptor`]): from each page's fonts and those of the forms it draws, forms read once
/// each and at most [`MAX_FORM_DEPTH`] deep, within [`MAX_EXPORT_FONT_DICTS`] dictionaries and
/// [`MAX_EXPORT_FONT_BYTES`] decoded.
fn font_programs(cos: &pdfcraft_cos::Document, pages: &[pdfcraft_export::Page]) -> FontFacts {
    let mut budget = pdfcraft_cos::DecodeBudget::new(MAX_EXPORT_FONT_BYTES, 0);
    font_programs_within(cos, pages, &mut budget)
}

/// The fonts' programs and descriptors a Word export reads ([`font_programs`]).
pub(crate) type FontFacts = (Vec<pdfcraft_export::FontProgram>, Vec<pdfcraft_export::FontDescriptor>);

/// What the descriptor of the font dictionary `font` (a composite font's, its descendant's) says
/// of the face its text names `base`: its `/Flags` (ISO 32000-1 §9.8.2) and the PANOSE number of
/// its `/Style` (§9.8.3.2), a 12-byte string whose last ten bytes are the number.
fn font_descriptor(cos: &pdfcraft_cos::Document, font: &pdfcraft_cos::Dict, base: &str) -> pdfcraft_export::FontDescriptor {
    let first = |o: &pdfcraft_cos::Object| cos.resolve(o).as_array().and_then(|a| a.first().cloned());
    let descendant = font.get(b"DescendantFonts").and_then(first).and_then(|d| cos.dict(&d));
    let descriptor = descendant.as_ref().unwrap_or(font).get(b"FontDescriptor").and_then(|d| cos.dict(d));
    let flags = descriptor.as_ref().and_then(|d| d.get(b"Flags")).and_then(|f| cos.resolve(f).as_int()).and_then(|f| u32::try_from(f).ok());
    let style = descriptor.as_ref().and_then(|d| d.get(b"Style")).and_then(|s| cos.dict(s));
    let panose = style.as_ref().and_then(|s| s.get(b"Panose")).and_then(|p| {
        let p = cos.resolve(p);
        let bytes = &p.as_string()?.bytes;
        <[u8; 10]>::try_from(bytes.get(2..12)?).ok().filter(|_| bytes.len() == 12)
    });
    pdfcraft_export::FontDescriptor { base_font: base.to_string(), flags, panose }
}

/// [`font_programs`], decoding within `budget`. Pages and forms share resource dictionaries and
/// fonts by reference: each shared one is read once, so its repeats on later pages neither count
/// against [`MAX_EXPORT_FONT_DICTS`] nor decode its program again. A resource dictionary or form
/// reached again less deep is followed again, since forms it held past [`MAX_FORM_DEPTH`] may now
/// be within it; its fonts are still read once.
pub(crate) fn font_programs_within(
    cos: &pdfcraft_cos::Document,
    pages: &[pdfcraft_export::Page],
    budget: &mut pdfcraft_cos::DecodeBudget,
) -> FontFacts {
    use pdfcraft_cos::Object;
    let wanted: std::collections::BTreeSet<&str> = pages.iter().flat_map(|p| &p.blocks).map(|b| b.font.as_str()).filter(|f| !f.is_empty()).collect();
    let mut out = Vec::new();
    let mut descriptors: Vec<pdfcraft_export::FontDescriptor> = Vec::new();
    if wanted.is_empty() {
        return (out, descriptors);
    }
    // The least depth each form and resource dictionary was reached at.
    let mut seen: HashMap<ObjRef, usize> = HashMap::new();
    let mut seen_resources: HashMap<ObjRef, usize> = HashMap::new();
    let shallower = |seen: &mut HashMap<ObjRef, usize>, r: ObjRef, depth: usize| {
        let first = seen.get(&r).is_none_or(|&d| depth < d);
        if first {
            seen.insert(r, depth);
        }
        first
    };
    let mut seen_fonts: std::collections::HashSet<ObjRef> = std::collections::HashSet::new();
    let mut todo: Vec<(Object, usize)> =
        pdfcraft_model::pages(cos).into_iter().filter_map(|p| p.dict.get(b"Resources").cloned()).map(|r| (r, 0)).collect();
    todo.reverse();
    let mut looked = 0usize;
    while let Some((resources, depth)) = todo.pop() {
        if let Object::Ref(r) = &resources
            && !shallower(&mut seen_resources, *r, depth)
        {
            continue;
        }
        let Some(resources) = cos.dict(&resources) else { continue };
        let fonts = resources.get(b"Font").and_then(|f| cos.dict(f)).unwrap_or_default();
        for (_, font) in fonts.iter() {
            if let Object::Ref(r) = font
                && !seen_fonts.insert(*r)
            {
                continue;
            }
            looked += 1;
            if looked > MAX_EXPORT_FONT_DICTS {
                return (out, descriptors);
            }
            let Some(font) = cos.dict(font) else { continue };
            let base = pdfcraft_fonts::pdf::base_font_name(cos, &font);
            // The first font of a name that its text is set in describes its face.
            if wanted.contains(base.as_str()) && !descriptors.iter().any(|d| d.base_font == base) {
                descriptors.push(font_descriptor(cos, &font, &base));
            }
            // One name may stand for several programs (a simple and a composite font of one subset).
            if !wanted.contains(base.as_str())
                || out.iter().filter(|p: &&pdfcraft_export::FontProgram| p.base_font == base).count() >= MAX_PROGRAMS_PER_FONT
            {
                continue;
            }
            if let Some(program) = pdfcraft_fonts::pdf::embedded_sfnt_within(cos, &font, budget)
                && !out.iter().any(|p| p.base_font == base && p.program == program)
            {
                out.push(pdfcraft_export::FontProgram { base_font: base, program });
            }
        }
        if depth >= MAX_FORM_DEPTH {
            continue;
        }
        let forms = resources.get(b"XObject").and_then(|x| cos.dict(x)).unwrap_or_default();
        for (_, form) in forms.iter() {
            if let Object::Ref(r) = form
                && !shallower(&mut seen, *r, depth + 1)
            {
                continue;
            }
            let form = cos.resolve(form);
            let Object::Stream(stream) = form.as_ref() else { continue };
            if stream.dict.name(b"Subtype") != Some(b"Form".as_slice()) {
                continue;
            }
            if let Some(r) = stream.dict.get(b"Resources") {
                todo.push((r.clone(), depth + 1));
            }
        }
    }
    (out, descriptors)
}

/// An image object prepared for Office export: its file extension and encoded bytes, or why it is
/// left out (`Err(true)`: past [`MAX_EXPORT_IMAGE_BYTES`], or what the export may decode;
/// `Err(false)`: it can't be encoded).
type PreparedImage = Result<(&'static str, Arc<[u8]>), bool>;

/// `r`, a box in the page's default user space, on the visible page in points, y up: export
/// uses the visible page, and raw PDF coordinates include CropBox offsets and precede /Rotate
/// and /UserUnit.
fn view_rect(info: &pdfcraft_render::PageInfo, r: [f64; 4]) -> [f64; 4] {
    let a = info.user_to_view(r[0] as f32, r[1] as f32);
    let b = info.user_to_view(r[2] as f32, r[3] as f32);
    [a[0].min(b[0]) as f64, (info.height - a[1].max(b[1])) as f64, a[0].max(b[0]) as f64, (info.height - a[1].min(b[1])) as f64]
}

/// Whether a box on the visible page (points, y up) shows any of itself on `info`'s page: it
/// overlaps the page's displayed width and height.
fn on_page(rect: [f64; 4], info: &pdfcraft_render::PageInfo) -> bool {
    let (w, h) = (f64::from(info.width), f64::from(info.height));
    rect[0] < w && rect[2] > 0.0 && rect[1] < h && rect[3] > 0.0
}

/// Displayed points per user-space unit on `info`'s page (`/UserUnit`), 1 when the page has no
/// usable size.
pub(crate) fn display_unit(info: &pdfcraft_render::PageInfo) -> f64 {
    let crop_width = f64::from(info.crop[2] - info.crop[0]);
    let display_width = f64::from(if info.rotation.is_multiple_of(180) { info.width } else { info.height });
    if crop_width > 0.0 && crop_width.is_finite() && display_width.is_finite() { display_width / crop_width } else { 1.0 }
}

/// Whether a page of `cos` has an annotation a printed page shows other than a link or a
/// pop-up: one with the Print flag and without the Hidden flag (ISO 32000-2 §12.5.3).
fn prints_annotations(cos: &pdfcraft_cos::Document) -> bool {
    const HIDDEN: i64 = 2;
    const PRINT: i64 = 4;
    pdfcraft_model::pages(cos).iter().any(|page| {
        let Some(annots) = page.dict.get(b"Annots").map(|a| cos.resolve(a)) else { return false };
        annots.as_array().is_some_and(|list| {
            list.iter().any(|a| {
                let a = cos.resolve(a);
                let Some(d) = a.as_dict() else { return false };
                let flags = d.get(b"F").and_then(|f| cos.resolve(f).as_int()).unwrap_or(0);
                let subtype = d.get(b"Subtype").map(|s| cos.resolve(s));
                flags & PRINT != 0 && flags & HIDDEN == 0 && !matches!(subtype.as_deref().and_then(|s| s.as_name()), Some(b"Link" | b"Popup"))
            })
        })
    })
}

/// Bold and italic as a font's name says them (`Arial-BoldItalicMT`).
pub(crate) fn weight_and_slant(base_font: &str) -> (bool, bool) {
    let f = base_font.to_ascii_lowercase();
    // The style is what follows the family: after a hyphen or a comma (`Arial,BoldItalic`).
    let style = f.rsplit_once(['-', ',']).map_or("", |(_, s)| s);
    // URW's abbreviations: `Medi` is the bold of Nimbus Roman, `Ital` its italic; `Demi` and
    // `Semibold` are bold weights; `It`, `BdIt` and `Obl` the slanted ones. `Medium` is a weight
    // of its own, lighter than bold (OpenType, "OS/2" usWeightClass 500).
    let urw_medium = style.starts_with("medi") && !style.starts_with("medium");
    let bold = f.contains("bold") || f.contains("black") || f.contains("heavy") || urw_medium || ["demi", "bd"].iter().any(|w| style.starts_with(w));
    let italic = f.contains("italic")
        || f.contains("oblique")
        || style.contains("ital")
        || (style.ends_with("it") && style.len() <= 6)
        || style.starts_with("obl");
    (bold, italic)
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
        let Some(cos) = self.export_cos() else { return (Vec::new(), Vec::new()) };
        self.export_pages_from(&cos, images, image_budget)
    }

    /// [`Self::export_pages_checked`] reading `cos` ([`Self::export_cos`]).
    fn export_pages_from(&self, cos: &pdfcraft_cos::Document, images: bool, image_budget: usize) -> (Vec<pdfcraft_export::Page>, Vec<usize>) {
        self.export_pages_of(cos, images, image_budget, &mut pdfcraft_cos::ImageBudget::new(cos))
    }

    /// What an Office export reads: the document with the annotations a printed page shows baked
    /// into its pages, as a viewer draws them (each one's normal appearance at its `/Rect`, ISO
    /// 32000-2 §12.5.5): filled-in form fields, Fill & Sign text and signatures, a signature
    /// field's visible appearance, text boxes, stamps and ink. Only annotations with the Print
    /// flag and without the Hidden flag (§12.5.3), as printing chooses them
    /// ([`pdfcraft_print::keep_printed`]), and of those what flattening draws (not links,
    /// pop-ups, or a widget without an appearance). The copy is made in memory, once per export
    /// and only when a page has such an annotation; the open document, its undo history and its
    /// file (a signed one stays valid) are never touched. When flattening refuses (a field that
    /// shows `?` for text its font can't draw), the pages are read as they are.
    fn export_cos(&self) -> Option<std::borrow::Cow<'_, pdfcraft_cos::Document>> {
        let cos = &self.editor.as_ref()?.cos;
        if !prints_annotations(cos) {
            return Some(std::borrow::Cow::Borrowed(cos));
        }
        let flat = crate::doc_state::guard(|| {
            // As printing draws them: comments and fields without an appearance get the one the
            // page shows.
            let mut copy = crate::document::as_displayed(cos).unwrap_or_else(|| cos.clone());
            pdfcraft_print::keep_printed(&mut copy, pdfcraft_print::Content::DocumentAndMarkups);
            let pages: Vec<usize> = (0..pdfcraft_model::pages(&copy).len()).collect();
            match pdfcraft_edit::flatten(&mut copy, &pages, true, true) {
                Ok(drawn) if drawn > 0 => Some(copy),
                _ => None,
            }
        });
        Some(match flat {
            Ok(Some(copy)) => std::borrow::Cow::Owned(copy),
            _ => std::borrow::Cow::Borrowed(cos),
        })
    }

    /// [`Self::export_pages_checked`], its pictures decoded within `image_work`, which is shared
    /// by the whole export: a picture past it is left out like one past `image_budget`.
    #[cfg(test)]
    pub(crate) fn export_pages_within(
        &self,
        images: bool,
        image_budget: usize,
        image_work: &mut pdfcraft_cos::ImageBudget,
    ) -> (Vec<pdfcraft_export::Page>, Vec<usize>) {
        let Some(cos) = self.export_cos() else { return (Vec::new(), Vec::new()) };
        self.export_pages_of(&cos, images, image_budget, image_work)
    }

    /// [`Self::export_pages_within`] reading `cos` ([`Self::export_cos`]).
    fn export_pages_of(
        &self,
        cos: &pdfcraft_cos::Document,
        images: bool,
        image_budget: usize,
        image_work: &mut pdfcraft_cos::ImageBudget,
    ) -> (Vec<pdfcraft_export::Page>, Vec<usize>) {
        let mut truncated = Vec::new();
        // Each image object is encoded once and shared by every place that draws it.
        let mut encoded: HashMap<ObjRef, PreparedImage> = HashMap::new();
        let mut image_bytes = image_budget;
        // What the pages read of the document's structure tree, read once for all of them.
        let mut structure = pdfcraft_edit::StructureCache::new(cos);
        // The page tree walked once: looking each page up by its index would walk it again for
        // every page, and for each thing read of it.
        let leaves = pdfcraft_model::pages(cos);
        let mut pages: Vec<pdfcraft_export::Page> = self
            .info
            .pages
            .iter()
            .enumerate()
            .map(|(i, info)| {
                // Export uses the visible page in points, y up. Raw PDF coordinates include
                // CropBox offsets and precede /Rotate and /UserUnit.
                let visible_rect = |r: [f64; 4]| view_rect(info, r);
                let unit = display_unit(info);
                let leaf = leaves.get(i);
                let reading = leaf.and_then(|p| pdfcraft_edit::reading_blocks_within(&mut structure, p).ok()).unwrap_or_default();
                let forms_unread = reading.truncated;
                let cells = reading.cells;
                let elements = reading.elements;
                let levels = reading.levels;
                let row_rects = reading.row_rects;
                let row_words = reading.row_words;
                let row_natural = reading.row_natural;
                let blocks = reading
                    .blocks
                    .into_iter()
                    .enumerate()
                    .map(|(k, b)| ((cells.get(k).copied().flatten(), elements.get(k).copied().flatten(), levels.get(k).copied().flatten(), k), b))
                    .filter(|(_, b)| !b.text.trim().is_empty())
                    .map(|((cell, element, tag_level, k), b)| {
                        let (bold, italic) = weight_and_slant(&b.base_font);
                        // `text` is trimmed; the editor text keeps the source's own spaces.
                        let space_around = [b.editor_text.starts_with(char::is_whitespace), b.editor_text.ends_with(char::is_whitespace)];
                        let wraps: Vec<pdfcraft_export::Wrap> = b
                            .row_breaks
                            .iter()
                            .map(|w| pdfcraft_export::Wrap {
                                before: visible_rect(w.before),
                                next_word: visible_rect(w.next_word),
                                marked: w.marked,
                                gap: w.gap,
                            })
                            .collect();
                        let rows =
                            if wraps.is_empty() { Vec::new() } else { pdfcraft_export::rows(b.editor_text.split('\n').map(str::to_string), &wraps) };
                        pdfcraft_export::Block {
                            space_around,
                            // What a reflow keeps: wraps rejoined, a typed line break (a line that
                            // ended with room for the next word) kept as a newline, which the
                            // writers keep as a line break inside the paragraph.
                            text: if b.reflow_text.trim().is_empty() { b.text } else { b.reflow_text },
                            rect: visible_rect(b.rect),
                            size: b.size * unit,
                            bold,
                            italic,
                            color: b.color,
                            rotation: b.rotation - f64::from(info.rotation),
                            font: b.base_font,
                            cell: cell.map(|c| pdfcraft_export::CellTag {
                                table: c.table,
                                row: c.row,
                                cell: c.cell,
                                header: c.header,
                                row_span: c.row_span,
                                col_span: c.col_span,
                            }),
                            rows,
                            row_boxes: row_rects.get(k).map(|r| r.iter().map(|&r| visible_rect(r)).collect()).unwrap_or_default(),
                            row_words: row_words
                                .get(k)
                                .map(|rows| rows.iter().map(|words| words.iter().map(|&w| visible_rect(w)).collect()).collect())
                                .unwrap_or_default(),
                            // Widths are in default user space; the display unit scales them like the text.
                            row_natural: row_natural
                                .get(k)
                                .map(|rows| {
                                    rows.iter()
                                        .map(|n| n.map(|n| pdfcraft_export::Natural { glyphs: n.glyphs * unit, space: n.space.map(|s| s * unit) }))
                                        .collect()
                                })
                                .unwrap_or_default(),
                            element,
                            tag_level,
                        }
                    })
                    // Text drawn wholly off the visible page (printer's proof marks outside the
                    // crop box) is never shown, so it is not exported either.
                    .filter(|b| on_page(b.rect, info))
                    .collect();
                let placed = if images { leaf.and_then(|p| pdfcraft_edit::reading_images_of(cos, p).ok()).unwrap_or_default() } else { Vec::new() };
                let mut over_budget = false;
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
                        Some(pdfcraft_export::Image {
                            ext,
                            bytes,
                            rect: visible_rect(im.rect),
                            size: [im.matrix[0].hypot(im.matrix[1]) * unit, im.matrix[2].hypot(im.matrix[3]) * unit],
                            rotation: im.matrix[1].atan2(im.matrix[0]).to_degrees() - f64::from(info.rotation),
                        })
                    })
                    .collect();
                if forms_unread || over_budget {
                    truncated.push(i);
                }
                // The page colour (Edit a PDF ▸ Background, a producer's page fill) for formats that keep one.
                let background = leaf.and_then(|p| pdfcraft_edit::page_background_of(cos, p).ok()).flatten();
                // The ruled lines tell a drawn table from text that merely lines up (#5149).
                let painted = leaf.and_then(|p| pdfcraft_edit::painted_rules_of(cos, p).ok()).unwrap_or_default();
                let rules: Vec<[f64; 4]> = painted.iter().map(|r| visible_rect(r.rect)).collect();
                let rule_colors: Vec<Option<[f64; 3]>> = painted.iter().map(|r| r.color).collect();
                // Widths are in default user space; the display unit scales them like the text.
                let rule_widths: Vec<f64> = painted.iter().map(|r| r.width * unit).collect();
                // The bands and boxes the page paints, which Word shades its paragraphs and cells with.
                // The page's other paths (curves, slanted lines) tell where it draws a figure.
                let (fills, paths) = leaf.and_then(|p| pdfcraft_edit::page_fills_and_paths_of(cos, p).ok()).unwrap_or_default();
                let fills = fills.into_iter().map(|f| pdfcraft_export::Fill { rect: visible_rect(f.rect), color: f.color }).collect();
                let paths = paths.into_iter().map(|p| pdfcraft_export::PathMark { rect: visible_rect(p.rect), color: p.color }).collect();
                pdfcraft_export::Page {
                    width: info.width as f64,
                    height: info.height as f64,
                    blocks,
                    images,
                    background,
                    rules,
                    rule_colors,
                    rule_widths,
                    fills,
                    paths,
                }
            })
            .collect();
        // Wraps and typed breaks, told from the room each row had in its column or cell, and a
        // hyphen ending a row from the words the whole document sets.
        pdfcraft_export::settle_document_breaks(&mut pages);
        (pages, truncated)
    }

    /// Pages with no text and no pictures that still draw something (lettering set as outlines, a
    /// drawing) keep it as a lossless picture of the whole page, at [`DRAWN_PAGE_DPI`]: their text
    /// can't be read, and the export would otherwise leave them blank. Each picture is charged to
    /// `room`, the bytes left of [`MAX_EXPORT_IMAGE_BYTES`] ([`image_room`]). Returns the pages it
    /// could not picture (past [`MAX_DRAWN_PAGES`] or `room`, or a render that failed).
    pub(crate) fn picture_drawn_pages(&self, pages: &mut [pdfcraft_export::Page], room: &mut usize) -> Vec<usize> {
        let mut exporter: Option<crate::export::Exporter> = None;
        let (mut pictured, mut missed) = (0usize, Vec::new());
        for (i, page) in pages.iter_mut().enumerate() {
            if !page.blocks.is_empty() || !page.images.is_empty() {
                continue;
            }
            if pictured >= MAX_DRAWN_PAGES {
                missed.push(i);
                continue;
            }
            let ex = exporter.get_or_insert_with(|| crate::export::Exporter::from_source(self.picture_source()));
            match ex.png_unless_blank(i, DRAWN_PAGE_DPI) {
                Ok(Some(png)) => {
                    let Some(left) = room.checked_sub(png.len()) else {
                        missed.push(i);
                        continue;
                    };
                    *room = left;
                    let (w, h) = (page.width, page.height);
                    page.images.push(pdfcraft_export::Image {
                        ext: "png",
                        bytes: Arc::from(png),
                        rect: [0.0, 0.0, w, h],
                        size: [w, h],
                        rotation: 0.0,
                    });
                    // The picture holds the drawing: its lines and boxes are not drawn again.
                    (page.rules, page.rule_colors, page.rule_widths, page.fills) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
                    pictured += 1;
                }
                Ok(None) => {}
                Err(_) => missed.push(i),
            }
        }
        missed
    }

    /// Figures a flowing page draws as a group of artwork (a form XObject, drawn with curves as
    /// easily as with boxes) holding only labels ([`pdfcraft_export::drawn_figure_at`]) keep their
    /// drawing as a lossless picture of it without its text, at [`DRAWN_FIGURE_DPI`], which Word
    /// sets in place with the labels as text boxes on it. The page's boxes and lines inside it go
    /// with the picture; the pictures it draws inside it stay as they are, on top of it. At most
    /// [`MAX_DRAWN_FIGURES`]; a page that can't be drawn without its text keeps its figures as
    /// they were. Figures the page draws with curves or slanted lines among their parts (a pie or
    /// line chart, [`pdfcraft_export::drawn_path_figures`]), wherever their artwork is, are
    /// pictured the same way, with the labels set around them. Each picture is charged to `room`
    /// ([`Self::picture_drawn_pages`]); a figure past it keeps its drawing and labels as they are.
    pub(crate) fn picture_drawn_figures(&self, pages: &mut [pdfcraft_export::Page], room: &mut usize) {
        let Some(cos) = self.editor.as_ref().map(|e| &e.cos) else { return };
        let mut found: Vec<(usize, Vec<[f64; 4]>)> = Vec::new();
        let mut count = 0usize;
        // The page tree walked once, not once for every page.
        let leaves = pdfcraft_model::pages(cos);
        for (i, page) in pages.iter().enumerate() {
            if count >= MAX_DRAWN_FIGURES {
                break;
            }
            let Some(info) = self.info.pages.get(i) else { continue };
            if page.blocks.is_empty() {
                continue;
            }
            let forms: Vec<[f64; 4]> = match leaves.get(i).map(|p| pdfcraft_edit::page_images_of(cos, p)) {
                Some(Ok(placed)) => placed.iter().filter(|im| im.is_form).filter_map(|im| im.visible_rect).map(|r| view_rect(info, r)).collect(),
                _ => Vec::new(),
            };
            let mut regions: Vec<[f64; 4]> = Vec::new();
            let groups = forms.into_iter().filter(|r| pdfcraft_export::drawn_figure_at(page, *r));
            for r in groups.chain(pdfcraft_export::drawn_path_figures(page)) {
                let apart = |g: &[f64; 4]| r[2] <= g[0] || g[2] <= r[0] || r[3] <= g[1] || g[3] <= r[1];
                if count < MAX_DRAWN_FIGURES && regions.iter().all(apart) {
                    regions.push(r);
                    count += 1;
                }
            }
            if !regions.is_empty() {
                found.push((i, regions));
            }
        }
        if found.is_empty() {
            return;
        }
        // The pages as exports draw them, without their text.
        let src = self.picture_source();
        let Ok(mut copy) = pdfcraft_cos::Document::open_with_password(src.bytes.clone(), src.config.password.as_deref()) else { return };
        found.retain(|(i, _)| pdfcraft_edit::hide_text(&mut copy, *i).is_ok());
        let Ok(bytes) = pdfcraft_cos::write_incremental(&copy, &pdfcraft_cos::SaveOptions::default()) else { return };
        let mut ex = crate::export::Exporter::from_source(crate::export::ExportSource { bytes: Arc::new(bytes), ..src });
        for (i, regions) in found {
            let Some(page) = pages.get_mut(i) else { continue };
            for region in regions {
                let Ok(Some((png, rect))) = ex.region_png_unless_blank(i, region, DRAWN_FIGURE_DPI) else { continue };
                let Some(left) = room.checked_sub(png.len()) else { continue };
                *room = left;
                // Beneath the pictures the page draws in it, which stay as they are.
                let at =
                    page.images.iter().position(|im| im.rect[0] < rect[2] && rect[0] < im.rect[2] && im.rect[1] < rect[3] && rect[1] < im.rect[3]);
                page.images.insert(
                    at.unwrap_or(page.images.len()),
                    pdfcraft_export::Image { ext: "png", bytes: Arc::from(png), rect, size: [rect[2] - rect[0], rect[3] - rect[1]], rotation: 0.0 },
                );
                // The picture holds the drawing: its lines and boxes are not drawn again.
                drop_drawing_in(page, rect);
            }
        }
    }

    /// Icons a flowing page sets in its text as a small group of artwork with a word or two on it
    /// (a "tip" sign, [`pdfcraft_export::drawn_icons`]) become a picture of the icon with its
    /// words, at [`DRAWN_FIGURE_DPI`], which Word floats beside the paragraph that wraps around
    /// it. The page's text, boxes and lines inside it go with the picture. At most
    /// [`MAX_DRAWN_ICONS`]. Each picture is charged to `room` ([`Self::picture_drawn_pages`]); an
    /// icon past it keeps its drawing and words as they are.
    pub(crate) fn picture_drawn_icons(&self, pages: &mut [pdfcraft_export::Page], room: &mut usize) {
        let Some(cos) = self.editor.as_ref().map(|e| &e.cos) else { return };
        let mut found: Vec<(usize, Vec<[f64; 4]>)> = Vec::new();
        let mut count = 0usize;
        // The page tree walked once, not once for every page.
        let leaves = pdfcraft_model::pages(cos);
        for (i, page) in pages.iter().enumerate() {
            if count >= MAX_DRAWN_ICONS {
                break;
            }
            let Some(info) = self.info.pages.get(i) else { continue };
            if page.blocks.is_empty() {
                continue;
            }
            let Some(Ok(placed)) = leaves.get(i).map(|p| pdfcraft_edit::page_images_of(cos, p)) else { continue };
            let forms: Vec<[f64; 4]> = placed.iter().filter(|im| im.is_form).filter_map(|im| im.visible_rect).map(|r| view_rect(info, r)).collect();
            let mut regions: Vec<[f64; 4]> = Vec::new();
            for (r, icon) in forms.iter().zip(pdfcraft_export::drawn_icons(page, &forms)) {
                let apart = |g: &[f64; 4]| r[2] <= g[0] || g[2] <= r[0] || r[3] <= g[1] || g[3] <= r[1];
                if icon && count < MAX_DRAWN_ICONS && regions.iter().all(apart) {
                    regions.push(*r);
                    count += 1;
                }
            }
            if !regions.is_empty() {
                found.push((i, regions));
            }
        }
        if found.is_empty() {
            return;
        }
        // The pages as exports draw them, with their text: an icon's words are part of it.
        let mut ex = crate::export::Exporter::from_source(self.picture_source());
        for (i, regions) in found {
            let Some(page) = pages.get_mut(i) else { continue };
            for region in regions {
                // At the icon's own box: the picture's whole pixels reach a little past it, which
                // would set it over the text beside it.
                let Ok(Some((png, _))) = ex.region_png_unless_blank(i, region, DRAWN_FIGURE_DPI) else { continue };
                let Some(left) = room.checked_sub(png.len()) else { continue };
                *room = left;
                let rect = region;
                page.images.push(pdfcraft_export::Image {
                    ext: "png",
                    bytes: Arc::from(png),
                    rect,
                    size: [rect[2] - rect[0], rect[3] - rect[1]],
                    rotation: 0.0,
                });
                // The picture holds the icon's words and its drawing.
                let area = |r: [f64; 4]| (r[2] - r[0]).max(0.0) * (r[3] - r[1]).max(0.0);
                let shared = |r: [f64; 4]| area([r[0].max(rect[0]), r[1].max(rect[1]), r[2].min(rect[2]), r[3].min(rect[3])]);
                page.blocks.retain(|b| !(area(b.rect) > 0.0 && shared(b.rect) >= 0.5 * area(b.rect)));
                drop_drawing_in(page, rect);
            }
        }
    }

    /// What the pictures an Office export draws of its pages are drawn from: the pages as shown,
    /// without the annotations that don't print ([`pdfcraft_print::keep_printed`]), so a picture
    /// holds no more than the text, which is read from the printed pages ([`Self::export_cos`]).
    /// The copy is made only when a page has annotations; as shown when it can't be.
    fn picture_source(&self) -> crate::export::ExportSource {
        let src = self.export_source();
        let annotated = self.editor.as_ref().is_some_and(|e| {
            pdfcraft_model::pages(&e.cos)
                .iter()
                .any(|p| p.dict.get(b"Annots").is_some_and(|a| e.cos.resolve(a).as_array().is_some_and(|a| !a.is_empty())))
        });
        if !annotated {
            return src;
        }
        let printed = crate::doc_state::guard(|| {
            let mut copy = pdfcraft_cos::Document::open_with_password(src.bytes.clone(), src.config.password.as_deref()).ok()?;
            pdfcraft_print::keep_printed(&mut copy, pdfcraft_print::Content::DocumentAndMarkups);
            pdfcraft_cos::write_incremental(&copy, &pdfcraft_cos::SaveOptions::default()).ok()
        });
        match printed {
            Ok(Some(bytes)) => crate::export::ExportSource { bytes: Arc::new(bytes), ..src },
            _ => src,
        }
    }

    /// The document as a Word, PowerPoint, HTML or RTF file.
    pub fn export_office(&self, format: OfficeFormat) -> Vec<u8> {
        self.export_office_checked(format).bytes
    }

    /// [`Self::export_office`], and the pages whose text it had to leave out
    /// ([`OfficeExport::truncated_pages`]).
    pub fn export_office_checked(&self, format: OfficeFormat) -> OfficeExport {
        // The pages as they print, read once for the text and the fonts it is set in.
        let cos = self.export_cos();
        // Markdown leaves pictures out.
        let images = !matches!(format, OfficeFormat::Markdown);
        let (mut pages, mut truncated_pages) = cos.as_deref().map(|c| self.export_pages_from(c, images, MAX_EXPORT_IMAGE_BYTES)).unwrap_or_default();
        if !matches!(format, OfficeFormat::Markdown) {
            // The pictures drawn of the pages share the budget of those the pages hold.
            let mut room = image_room(&pages);
            truncated_pages.extend(self.picture_drawn_pages(&mut pages, &mut room));
            if matches!(format, OfficeFormat::Docx) {
                self.picture_drawn_icons(&mut pages, &mut room);
                self.picture_drawn_figures(&mut pages, &mut room);
            }
            truncated_pages.sort_unstable();
            truncated_pages.dedup();
        }
        let title = self.info.title.clone().unwrap_or_else(|| self.name.trim_end_matches(".pdf").to_string());
        // Word and HTML name the document's language (`/Lang`), so spelling is checked in it.
        let language = self.initial_view().language;
        let mut fonts = Vec::new();
        let bytes = match format {
            OfficeFormat::Docx => {
                let (programs, descriptors) = cos.as_deref().map(|c| font_programs(c, &pages)).unwrap_or_default();
                let (bytes, notes) = pdfcraft_export::docx_with_fonts(&pages, &title, language.as_deref(), &programs, &descriptors);
                fonts = notes;
                bytes
            }
            OfficeFormat::Pptx => pdfcraft_export::pptx(&pages, &title),
            OfficeFormat::Html => pdfcraft_export::html_with_language(&pages, &title, language.as_deref()).into_bytes(),
            OfficeFormat::HtmlSimple => pdfcraft_export::html_simple_with_language(&pages, &title, language.as_deref()).into_bytes(),
            OfficeFormat::Rtf => {
                // RTF embeds no fonts; the descriptors choose the substitutes, as Word's do.
                let (_, descriptors) = cos.as_deref().map(|c| font_programs(c, &pages)).unwrap_or_default();
                let (rtf, omitted) = pdfcraft_export::rtf_with_fonts(&pages, &title, &descriptors);
                truncated_pages.extend(omitted);
                truncated_pages.sort_unstable();
                truncated_pages.dedup();
                rtf.into_bytes()
            }
            OfficeFormat::Markdown => pdfcraft_export::markdown(&pages).into_bytes(),
        };
        OfficeExport { bytes, truncated_pages, fonts }
    }
}

/// What the pictures of `pages` leave of [`MAX_EXPORT_IMAGE_BYTES`] for those an export draws of
/// them: each picture counted once, however many places show it.
pub(crate) fn image_room(pages: &[pdfcraft_export::Page]) -> usize {
    let mut seen = std::collections::HashSet::new();
    let used =
        pages.iter().flat_map(|p| &p.images).filter(|im| seen.insert(im.bytes.as_ptr())).fold(0usize, |sum, im| sum.saturating_add(im.bytes.len()));
    MAX_EXPORT_IMAGE_BYTES.saturating_sub(used)
}

/// Leaves out the boxes, lines and other paths `page` draws inside `rect`, which a picture of
/// that region holds.
fn drop_drawing_in(page: &mut pdfcraft_export::Page, rect: [f64; 4]) {
    let inside = |r: &[f64; 4]| r[0] >= rect[0] - 0.5 && r[1] >= rect[1] - 0.5 && r[2] <= rect[2] + 0.5 && r[3] <= rect[3] + 0.5;
    let keep: Vec<bool> = page.rules.iter().map(|r| !inside(r)).collect();
    let kept = |k: usize| keep.get(k).copied().unwrap_or(true);
    page.rule_colors = page.rule_colors.iter().enumerate().filter(|(k, _)| kept(*k)).map(|(_, c)| *c).collect();
    page.rule_widths = page.rule_widths.iter().enumerate().filter(|(k, _)| kept(*k)).map(|(_, w)| *w).collect();
    page.rules = page.rules.iter().enumerate().filter(|(k, _)| kept(*k)).map(|(_, r)| *r).collect();
    page.fills.retain(|f| !inside(&f.rect));
    page.paths.retain(|p| !inside(&p.rect));
}
