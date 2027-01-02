use super::{
    Arc, CombineSource, Combined, DataFormat, DocId, EditError, Hairlines, HairlinesFixed, Hidden, ImagePage, ImageResolution,
    LOW_RESOLUTION_PRINT_DPI, OptimizeReport, SaveOptions, Session, SourceKind, SplitPart, check_reopens, decode_text, guard, office_to_pdf,
    open_source, open_source_with, optimize, print, print_layer_states, print_raster, set_default_layer_state, source_kind, writable, write_full,
};

/// Why a printed header or footer was refused for a print that goes as pictures.
const RUNNING_AS_PICTURES: &str = "a header or footer on the print prints with the pages as they are, not as pictures: leave out as_image, black_only and app-managed colour (a document that allows only low-resolution printing always prints as pictures)";

/// Refuses a printed header or footer line that would run off its page. The preview doesn't show
/// the text, so a clipped line would otherwise be found only on paper.
fn refuse_too_wide(
    cos: &pdfcraft_cos::Document,
    pages: &[usize],
    running: &crate::HeaderFooter,
    cx: &pdfcraft_edit::Context,
) -> Result<(), EditError> {
    if let Some(t) = pdfcraft_edit::header_footer_too_wide(cos, pages, running, cx)? {
        return Err(pdfcraft_edit::EditError::Invalid(too_wide(&t)).into());
    }
    refuse_off_page(cos, pages, running, cx)
}

/// Refuses a printed header or footer line that would fall above or below its page.
fn refuse_off_page(
    cos: &pdfcraft_cos::Document,
    pages: &[usize],
    running: &crate::HeaderFooter,
    cx: &pdfcraft_edit::Context,
) -> Result<(), EditError> {
    match pdfcraft_edit::header_footer_off_page(cos, pages, running, cx)? {
        Some(o) => Err(pdfcraft_edit::EditError::Invalid(off_page(&o)).into()),
        None => Ok(()),
    }
}

/// What [`refuse_off_page`] says of the line `o`.
fn off_page(o: &pdfcraft_edit::OffPage) -> String {
    format!(
        "the header or footer line \"{}\" would print above or below page {}, which is {:.0} pt tall: choose smaller top and bottom margins or a smaller font size",
        o.line,
        o.page + 1,
        o.height
    )
}

/// What [`refuse_too_wide`] says of the line `t`.
fn too_wide(t: &pdfcraft_edit::TooWide) -> String {
    format!(
        "the header or footer line \"{}\" is {:.0} pt wide, more than the {:.0} pt page {} has for it: shorten it, or choose a smaller font size or margins",
        t.line,
        // Rounded apart, so the two numbers never read the same.
        t.width.ceil(),
        t.room.max(0.0).floor(),
        t.page + 1
    )
}

/// Why printer's marks were refused for a print that goes as pictures.
const MARKS_AS_PICTURES: &str = "printer marks print with the pages as they are, not as pictures: leave out as_image and app-managed colour (a document that allows only low-resolution printing always prints as pictures)";

/// Whether a conversion may run LibreOffice for an Office document (seconds, in another
/// process) or must refuse it because the caller is on the frame thread.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Office {
    Convert,
    Refuse,
}

impl Session {
    /// The page count of another PDF (Replace Pages, Insert Pages dialogs).
    pub fn page_count_of(&self, name: &str, bytes: &Arc<Vec<u8>>) -> Result<usize, EditError> {
        Ok(pdfcraft_organize::page_count(&open_source(name, bytes)?)?)
    }

    /// A new blank document (Create ▸ Blank page).
    pub fn create_blank(&self, width: f64, height: f64, pages: usize) -> Result<Arc<Vec<u8>>, EditError> {
        self.write_new(&pdfcraft_create::blank(width, height, pages)?)
    }

    /// A new document with one page per image (PNG, JPEG).
    pub fn create_from_images(&self, images: &[(String, Vec<u8>)]) -> Result<Arc<Vec<u8>>, EditError> {
        self.write_new(&pdfcraft_create::from_images(images)?)
    }

    /// Create image pages at embedded resolution or a fixed dpi, without resampling.
    pub fn create_from_images_with_resolution(&self, images: &[(String, Vec<u8>)], resolution: ImageResolution) -> Result<Arc<Vec<u8>>, EditError> {
        self.create_from_images_with(images, resolution, ImagePage::Image)
    }

    /// Create image pages at a resolution, each on its own size or on one fixed sheet (scaled to
    /// fit and centred). Pixels are never resampled either way.
    pub fn create_from_images_with(
        &self,
        images: &[(String, Vec<u8>)],
        resolution: ImageResolution,
        page: ImagePage,
    ) -> Result<Arc<Vec<u8>>, EditError> {
        self.write_new(&pdfcraft_create::from_images_with(images, resolution, page)?)
    }

    /// A new document from plain text (US Letter, 11 pt Helvetica, or the bundled Inter face for
    /// text with Latin, Greek or Cyrillic letters Helvetica can't draw). Text neither can draw is
    /// refused, naming the line and the character (never set as `?`).
    pub fn create_from_text(&self, title: &str, text: &str) -> Result<Arc<Vec<u8>>, EditError> {
        self.write_new(&pdfcraft_create::from_text(title, text, pdfcraft_create::LETTER, 11.0)?)
    }

    /// [`Self::create_from_text`] for a report PdfCraft writes from documents (comment summaries,
    /// compare reports), which can quote any language: when the bundled Inter face can't draw it
    /// all, characters Helvetica can't draw are written as `[U+XXXX]`, and the report's first line
    /// says so, rather than the report being refused.
    pub(crate) fn create_report(&self, title: &str, text: &str) -> Result<Arc<Vec<u8>>, EditError> {
        let (doc, _escaped) = pdfcraft_create::from_text_escaped(title, text, pdfcraft_create::LETTER, 11.0)?;
        self.write_new(&doc)
    }

    /// Convert a file Create understands (an image, plain text or an Office document) to PDF
    /// bytes; a PDF is checked (it must open and allow copying pages) and returned as it is.
    /// An Office document runs LibreOffice ([`office_to_pdf`]), which takes seconds: keep it off
    /// the frame thread ([`Self::convert_to_pdf_inline`] there).
    pub fn convert_to_pdf(&self, name: &str, bytes: &Arc<Vec<u8>>) -> Result<(SourceKind, Arc<Vec<u8>>), EditError> {
        self.convert(name, bytes, Office::Convert, ImagePage::Image)
    }

    /// [`Self::convert_to_pdf`], putting an image source on `page`. A PDF, text or Office source is
    /// unaffected: only an image is laid onto a sheet of a chosen size.
    pub fn convert_to_pdf_with(&self, name: &str, bytes: &Arc<Vec<u8>>, page: ImagePage) -> Result<(SourceKind, Arc<Vec<u8>>), EditError> {
        self.convert(name, bytes, Office::Convert, page)
    }

    /// [`Self::convert_to_pdf`] for a caller on the frame thread, which must not wait seconds for
    /// LibreOffice: an Office document is refused, pointing to File ▸ Open, which converts it in
    /// the background.
    pub fn convert_to_pdf_inline(&self, name: &str, bytes: &Arc<Vec<u8>>) -> Result<(SourceKind, Arc<Vec<u8>>), EditError> {
        self.convert(name, bytes, Office::Refuse, ImagePage::Image)
    }

    fn convert(&self, name: &str, bytes: &Arc<Vec<u8>>, office: Office, page: ImagePage) -> Result<(SourceKind, Arc<Vec<u8>>), EditError> {
        let Some(kind) = source_kind(name, bytes) else {
            return Err(EditError::Source(format!(
                "{name}: this file type can't be converted; use a PDF, an image, a .txt file or a Word, Excel or PowerPoint file"
            )));
        };
        if kind == SourceKind::Office && office == Office::Refuse {
            return Err(EditError::Source(format!(
                "{name}: Word, Excel and PowerPoint files can't be added here yet; open it with File ▸ Open, which converts it to a PDF"
            )));
        }
        let title = name.rsplit_once('.').map_or(name, |(s, _)| s);
        // Image decoders read untrusted bytes: a panic in one must not take the app down.
        let created = guard(|| match kind {
            SourceKind::Pdf => open_source(name, bytes).map(|_| bytes.clone()),
            SourceKind::Image => self.create_from_images_with(&[(name.to_string(), bytes.to_vec())], ImageResolution::Embedded, page),
            SourceKind::Text => self.create_from_text(title, &decode_text(bytes)),
            SourceKind::Office => office_to_pdf(name, bytes),
        })
        .map_err(|_| EditError::Source(format!("{name}: the file could not be read")))?;
        Ok((kind, created?))
    }

    /// A file for Insert Pages into `dest`, as PDF bytes and its page count: an image, text or
    /// Office file is converted, and a PDF is checked as the insert itself checks it, so a file
    /// under `dest`'s own protection that withholds only page extraction is accepted, as pasted
    /// pages are (#5081). An Office document runs LibreOffice: keep it off the frame thread
    /// ([`Self::insert_source_inline`] there).
    pub fn insert_source(&self, dest: DocId, name: &str, bytes: &Arc<Vec<u8>>) -> Result<(usize, Arc<Vec<u8>>), EditError> {
        self.insert_source_with(dest, name, bytes, Office::Convert)
    }

    /// [`Self::insert_source`] on the frame thread: Office documents are refused, as
    /// [`Self::convert_to_pdf_inline`] refuses them. PDFs are still checked as the insert itself
    /// checks them (#5081).
    pub fn insert_source_inline(&self, dest: DocId, name: &str, bytes: &Arc<Vec<u8>>) -> Result<(usize, Arc<Vec<u8>>), EditError> {
        self.insert_source_with(dest, name, bytes, Office::Refuse)
    }

    fn insert_source_with(&self, dest: DocId, name: &str, bytes: &Arc<Vec<u8>>, office: Office) -> Result<(usize, Arc<Vec<u8>>), EditError> {
        if !matches!(source_kind(name, bytes), Some(SourceKind::Pdf)) {
            let (_, pdf) = self.convert(name, bytes, office, ImagePage::Image)?;
            return Ok((self.page_count_of(name, &pdf)?, pdf));
        }
        let src = crate::sources::open_source_into(name, bytes, self.cos(dest)?)?;
        Ok((pdfcraft_organize::page_count(&src)?, bytes.clone()))
    }

    /// The page count of a PDF for Replace Pages in `dest`, checked as the replace itself checks
    /// it: as with [`Self::insert_source`], a file under `dest`'s own protection that withholds
    /// only page extraction is accepted (#5081).
    pub fn replace_source(&self, dest: DocId, name: &str, bytes: &Arc<Vec<u8>>) -> Result<usize, EditError> {
        Ok(pdfcraft_organize::page_count(&crate::sources::open_source_into(name, bytes, self.cos(dest)?)?)?)
    }

    /// A file for Combine as PDF bytes: an image, text or Office file is converted; a PDF is
    /// returned as it is, unchecked (Combine reads it itself, with its password), as is a file
    /// named .pdf without a `%PDF-` header, which the reader may still open.
    pub fn as_pdf(&self, name: &str, bytes: &Arc<Vec<u8>>) -> Result<Arc<Vec<u8>>, EditError> {
        self.as_pdf_with(name, bytes, Office::Convert)
    }

    /// [`Self::as_pdf`] on the frame thread: Office documents are refused, as
    /// [`Self::convert_to_pdf_inline`] refuses them.
    pub fn as_pdf_inline(&self, name: &str, bytes: &Arc<Vec<u8>>) -> Result<Arc<Vec<u8>>, EditError> {
        self.as_pdf_with(name, bytes, Office::Refuse)
    }

    fn as_pdf_with(&self, name: &str, bytes: &Arc<Vec<u8>>, office: Office) -> Result<Arc<Vec<u8>>, EditError> {
        let pdf = match source_kind(name, bytes) {
            Some(SourceKind::Pdf) => true,
            Some(SourceKind::Image | SourceKind::Text | SourceKind::Office) => false,
            None => name.to_ascii_lowercase().ends_with(".pdf"),
        };
        if pdf { Ok(bytes.clone()) } else { self.convert(name, bytes, office, ImagePage::Image).map(|(_, pdf)| pdf) }
    }

    /// Reduce File Size: Acrobat's defaults (colour and grey images above 225 ppi to 150 ppi,
    /// JPEG medium quality; black-and-white averaged down to 300 ppi above 450 ppi, and stored as
    /// CCITT Group 4 whenever smaller; thumbnails dropped), identical resources merged, unused
    /// objects dropped, objects packed into compressed object streams. Returns the bytes, how
    /// many objects were merged and how many images stayed as they were, past what one run may
    /// decode. The open document is not changed (Acrobat saves the reduced copy as a new file).
    ///
    /// Reduce File Size writes only a copy smaller than the document's file (#490), so only such
    /// a copy is checked before it is returned: one that does not reopen is refused with
    /// [`EditError::UnusableCopy`]. A copy that isn't smaller comes back unchecked, for the caller
    /// to report and not write.
    pub fn reduced_bytes(&self, id: DocId) -> Result<(Arc<Vec<u8>>, usize, usize), EditError> {
        let before = self.get(id).ok_or(EditError::NoDocument)?.bytes.len();
        let (bytes, report, check) = self.optimized_candidate(id, &optimize::Settings::default(), &[])?;
        if bytes.len() < before {
            check.check(&bytes, crate::CopyOf::Reduce)?;
        }
        Ok((bytes, report.merged, report.optimize.images_refused))
    }

    /// Optimize PDF ▸ Advanced optimization: `settings` for images and objects, plus Remove
    /// Hidden Information's `discard` categories (user data). A full rewrite: signed documents
    /// are refused. The open document is not changed. This is [`Self::optimize_job`] run in
    /// place, without progress. The copy is checked like a save: one that does not reopen is
    /// refused with [`EditError::UnusableCopy`].
    pub fn optimized_bytes(&self, id: DocId, settings: &optimize::Settings, discard: &[Hidden]) -> Result<(Arc<Vec<u8>>, OptimizeReport), EditError> {
        let (bytes, report, check) = self.optimized_candidate(id, settings, discard)?;
        check.check(&bytes, crate::CopyOf::Optimize)?;
        Ok((bytes, report))
    }

    /// [`Self::optimized_bytes`] without the check, for a caller that may not write the copy (a
    /// step that keeps the smaller of two): the copy and the [`crate::optimizer::CopyCheck`] it
    /// must pass before it is written.
    pub fn optimized_candidate(
        &self,
        id: DocId,
        settings: &optimize::Settings,
        discard: &[Hidden],
    ) -> Result<(Arc<Vec<u8>>, OptimizeReport, crate::optimizer::CopyCheck), EditError> {
        self.optimized_candidate_with(id, settings, discard, false)
    }

    /// [`Self::optimized_candidate`], first unembedding the fonts a reader can substitute when
    /// `unembed_fonts` is set ([`crate::optimizer::OptimizeJob::unembed_fonts`]).
    pub fn optimized_candidate_with(
        &self,
        id: DocId,
        settings: &optimize::Settings,
        discard: &[Hidden],
        unembed_fonts: bool,
    ) -> Result<(Arc<Vec<u8>>, OptimizeReport, crate::optimizer::CopyCheck), EditError> {
        let job = self.optimize_job(id, settings, discard)?.unembed_fonts(unembed_fonts);
        let check = job.copy_check();
        let (bytes, report) = job.run(|_| true)?;
        Ok((bytes, report, check))
    }

    /// Export comments and/or form data: XFDF and FDF carry either or both; XML, CSV and text
    /// are form data only.
    pub fn export_data(&self, id: DocId, format: DataFormat, comments: bool, fields: bool) -> Result<Vec<u8>, EditError> {
        let doc = self.get(id).ok_or(EditError::NoDocument)?;
        let cos = match doc.editor.as_ref() {
            Some(e) => e.cos.clone(),
            None => {
                pdfcraft_cos::Document::open_with_password(doc.bytes.clone(), doc.password.as_deref()).map_err(|e| EditError::Write(e.to_string()))?
            }
        };
        // An XFA form's data is its datasets, as Acrobat exports it: XML or an XDP.
        let xfa = doc.info.xfa.is_some();
        if format == DataFormat::Xdp && !xfa {
            return Err(EditError::Invalid("XDP holds XFA form data; this document is not an XFA form (use .xml, .csv or .txt)".into()));
        }
        // Comments and form data, the XFA datasets whole, are the document's content copied out
        // of it (Table 22, bit 5), as the text exports are.
        doc.check_copying()?;
        guard(|| match format {
            DataFormat::Xfdf => Ok(pdfcraft_xfdf::export_xfdf(&cos, comments, fields, &doc.name).into_bytes()),
            DataFormat::Fdf => pdfcraft_xfdf::export_fdf(&cos, comments, fields, &doc.name).map_err(|e| e.to_string()),
            DataFormat::Xml | DataFormat::Xdp if xfa => {
                pdfcraft_xfa::export_data(&cos, format == DataFormat::Xdp, &doc.name).map(String::into_bytes).map_err(|e| e.to_string())
            }
            other => Ok(pdfcraft_xfdf::export_data(&cos, other).into_bytes()),
        })
        .map_err(EditError::Write)?
        .map_err(EditError::Write)
    }

    /// What Convert colours would change on `pages` of `id`, without changing the document.
    pub fn count_colours(&self, id: DocId, pages: &[usize], settings: &pdfcraft_edit::ConvertColours) -> pdfcraft_edit::ColoursConverted {
        let Some(doc) = self.get(id) else { return Default::default() };
        let Some(editor) = doc.editor.as_ref() else { return Default::default() };
        let mut cos = editor.cos.clone();
        let mut recolour = |doc: &pdfcraft_cos::Document, s: &pdfcraft_cos::Stream, t: pdfcraft_edit::ColourTarget| {
            let target = match t {
                pdfcraft_edit::ColourTarget::Gray => pdfcraft_optimize::ImageTarget::Gray,
                pdfcraft_edit::ColourTarget::Rgb => pdfcraft_optimize::ImageTarget::Rgb,
                pdfcraft_edit::ColourTarget::Cmyk => pdfcraft_optimize::ImageTarget::Cmyk,
            };
            pdfcraft_optimize::recolour_image(doc, s, target)
        };
        // The preview runs the image decoders over the document's own bytes; a panic in one is
        // a count of nothing, not a crash.
        crate::doc_state::guard_logged("previewing the colour conversion", || {
            pdfcraft_edit::convert_colours(&mut cos, pages, settings, &mut recolour).unwrap_or_default()
        })
        .unwrap_or_default()
    }

    /// What Convert spots to process would change in `id` for `inks`, and what it would refuse,
    /// without changing the document.
    pub fn count_spots_to_process(&self, id: DocId, inks: &[String]) -> Result<pdfcraft_edit::SpotsConverted, String> {
        let doc = self.get(id).ok_or("no such document")?;
        let editor = doc.editor.as_ref().ok_or("the document is not editable")?;
        let mut cos = editor.cos.clone();
        // The preview decodes the document's own images; a panic in a decoder is an error here.
        guard(|| pdfcraft_edit::convert_spots_to_process(&mut cos, inks))?.map_err(|e| e.to_string())
    }

    /// How many hairlines [`Edit::FixHairlines`] would change on `pages` of `id`, and on how many
    /// pages, without changing the document (the edit itself refuses when there is nothing to fix).
    pub fn count_hairlines(&self, id: DocId, pages: &[usize], settings: &Hairlines) -> HairlinesFixed {
        let Some(doc) = self.get(id) else { return HairlinesFixed::default() };
        let Some(editor) = doc.editor.as_ref() else { return HairlinesFixed::default() };
        let mut cos = editor.cos.clone();
        pdfcraft_edit::fix_hairlines(&mut cos, pages, settings).unwrap_or_default()
    }

    /// What [`Edit::RenameInk`] would change in `id`, without changing the document; an error
    /// when the names are refused or the document isn't open for editing.
    pub fn count_ink_rename(&self, id: DocId, from: &str, to: &str) -> Result<pdfcraft_edit::InkRenamed, EditError> {
        let doc = self.get(id).ok_or(EditError::NoDocument)?;
        let editor = doc.editor.as_ref().ok_or_else(|| EditError::ReadOnly(doc.read_only_reason.clone().unwrap_or_default()))?;
        let mut cos = editor.cos.clone();
        pdfcraft_edit::rename_ink(&mut cos, from, to).map_err(EditError::Edit)
    }

    /// XFDF with these comments (0-based page, position in the page's `/Annots`) and their
    /// replies: what Copy puts on the clipboard; [`Edit::PasteComments`] takes it back in.
    pub fn export_comments(&self, id: DocId, which: &[(usize, usize)]) -> Result<String, EditError> {
        let doc = self.get(id).ok_or(EditError::NoDocument)?;
        let cos = match doc.editor.as_ref() {
            Some(e) => e.cos.clone(),
            None => {
                pdfcraft_cos::Document::open_with_password(doc.bytes.clone(), doc.password.as_deref()).map_err(|e| EditError::Write(e.to_string()))?
            }
        };
        guard(|| pdfcraft_xfdf::export_xfdf_comments(&cos, which, &doc.name)).map_err(EditError::Write)
    }

    /// The print-ready PDF for `settings` (sheets laid out for the paper; see `pdfcraft-print`).
    pub fn print_pdf(&self, id: DocId, settings: &print::Settings) -> Result<Vec<u8>, EditError> {
        self.print_pdf_marked(id, settings, None)
    }

    /// Whether printer's marks fit around `pages` (0-based): [`pdfcraft_edit::add_printer_marks`]
    /// run on a scratch copy, so a page the marks would widen past the largest page a PDF can
    /// have is refused before anything (the Will Print actions) changes the document. Returns
    /// every page's displayed size on that copy, the pages [`Session::print_pdf_marked`] lays
    /// out, so a print job can be told which way its marked sheets run. The copy is dropped;
    /// [`Session::print_pdf_marked`] adds the marks again on the print copy.
    pub fn check_printer_marks(&self, id: DocId, pages: &[usize], marks: &crate::PrinterMarks) -> Result<Vec<(f64, f64)>, EditError> {
        let doc = self.get(id).ok_or(EditError::NoDocument)?;
        let mut cos = match doc.editor.as_ref() {
            Some(e) => e.cos.clone(),
            None => {
                pdfcraft_cos::Document::open_with_password(doc.bytes.clone(), doc.password.as_deref()).map_err(|e| EditError::Write(e.to_string()))?
            }
        };
        let mut pages = pages.to_vec();
        pages.sort_unstable();
        pages.dedup();
        pdfcraft_edit::add_printer_marks(&mut cos, &pages, marks, true)?;
        Ok(pdfcraft_model::pages(&cos).iter().map(|p| p.display_size(&cos)).collect())
    }

    /// Why [`Session::print_pdf_with`] would refuse to print `running` on `pages` (0-based):
    /// the header and footer drawn on a throwaway copy, so a caller can refuse before anything
    /// that changes the document (the Will Print actions) runs. A line too wide for its page is
    /// [`crate::RunningRefusal::TooWide`], one above or below its page is
    /// [`crate::RunningRefusal::OffPage`]; every other reason is `Other`.
    pub fn check_header_footer(
        &self,
        id: DocId,
        pages: &[usize],
        running: &crate::HeaderFooter,
        content: print::Content,
    ) -> Result<(), crate::RunningRefusal> {
        // A header and footer with no text prints nothing, so there is nothing to refuse.
        if running.text.iter().all(|t| t.trim().is_empty()) {
            return Ok(());
        }
        let doc = self.get(id).ok_or(EditError::NoDocument)?;
        let mut cos = match doc.editor.as_ref() {
            Some(e) => e.cos.clone(),
            None => {
                pdfcraft_cos::Document::open_with_password(doc.bytes.clone(), doc.password.as_deref()).map_err(|e| EditError::Write(e.to_string()))?
            }
        };
        // As the print stamps them: on the fields alone when only the fields print.
        if content == print::Content::FormFieldsOnly {
            pdfcraft_print::keep_printed(&mut cos, content);
        }
        let mut pages = pages.to_vec();
        pages.sort_unstable();
        pages.dedup();
        let cx = pdfcraft_edit::Context { date: self.today() };
        if let Some(t) = pdfcraft_edit::header_footer_too_wide(&cos, &pages, running, &cx).map_err(EditError::from)? {
            return Err(crate::RunningRefusal::TooWide(too_wide(&t)));
        }
        if let Some(o) = pdfcraft_edit::header_footer_off_page(&cos, &pages, running, &cx).map_err(EditError::from)? {
            return Err(crate::RunningRefusal::OffPage(off_page(&o)));
        }
        pdfcraft_edit::add_header_footer(&mut cos, &pages, running, false, &cx).map_err(EditError::from)?;
        Ok(())
    }

    /// [`Session::print_pdf`] with printer's marks (Acrobat's Marks and Bleeds) drawn around each
    /// printed page on the print copy only: the document itself gets none. A page is widened for
    /// them as [`pdfcraft_edit::add_printer_marks`] widens it, and marks the document already
    /// carries are replaced, so a page never prints two sets. With form fields only, the fields
    /// and the marks print and the page content doesn't. The pages print as they are, so
    /// marks can't go with a print as pictures (Print as image, app-managed colour, or a document
    /// that allows only low-resolution printing).
    pub fn print_pdf_marked(&self, id: DocId, settings: &print::Settings, marks: Option<&crate::PrinterMarks>) -> Result<Vec<u8>, EditError> {
        self.print_pdf_with(id, settings, marks, None)
    }

    /// [`Session::print_pdf_marked`] with a header and footer (`running`) drawn on each printed
    /// page of the print copy only, as [`pdfcraft_edit::add_header_footer`] draws them: the
    /// document itself is not changed, and headers and footers it already has print as well. One
    /// with no text is left out.
    /// Page numbers count from `start_number` across the printed pages in document order. The
    /// text goes on before the marks, so it sits on the page and the marks around it. Like the
    /// marks, it can't go with a print as pictures.
    pub fn print_pdf_with(
        &self,
        id: DocId,
        settings: &print::Settings,
        marks: Option<&crate::PrinterMarks>,
        running: Option<&crate::HeaderFooter>,
    ) -> Result<Vec<u8>, EditError> {
        let bytes = Arc::new(self.print_pdf_with_unchecked(id, settings, marks, running)?);
        // Checked before it is saved or sent to a printer, like any new file (#2166): it reopens,
        // and both readers see the same sheets.
        check_reopens(&bytes, None, None, None)?;
        Ok(Arc::unwrap_or_clone(bytes))
    }

    fn print_pdf_with_unchecked(
        &self,
        id: DocId,
        settings: &print::Settings,
        marks: Option<&crate::PrinterMarks>,
        running: Option<&crate::HeaderFooter>,
    ) -> Result<Vec<u8>, EditError> {
        // A header and footer with no text prints nothing, so it is no reason to refuse a print.
        let running = running.filter(|r| r.text.iter().any(|t| !t.trim().is_empty()));
        if running.is_some() && settings.area.is_some() {
            return Err(EditError::RunningWithArea);
        }
        let doc = self.get(id).ok_or(EditError::NoDocument)?;
        if !doc.allows_printing() {
            return Err(EditError::NotPermitted("printing"));
        }
        // Table 22, bit 12 clear: only a low-level representation may be printed, so the pages
        // always go as pictures, at no more than the low resolution.
        let low_res = doc.permissions().is_some_and(|p| !p.print_high_quality()).then(|| print::Raster {
            dpi: settings.raster.as_ref().map_or(LOW_RESOLUTION_PRINT_DPI, |r| r.dpi.min(LOW_RESOLUTION_PRINT_DPI)),
            grayscale: settings.raster.as_ref().is_some_and(|r| r.grayscale),
            black_only: settings.raster.as_ref().is_some_and(|r| r.black_only),
            colour: settings.raster.as_ref().and_then(|r| r.colour.clone()),
        });
        // Print as image: the pages used become pictures first, then the picture document is
        // imposed in their place (its page k is the k-th distinct source page used).
        if let Some(raster) = low_res.as_ref().or(settings.raster.as_ref()) {
            if marks.is_some() {
                return Err(EditError::Print(MARKS_AS_PICTURES.into()));
            }
            if running.is_some() {
                return Err(EditError::Print(RUNNING_AS_PICTURES.into()));
            }
            let mut distinct: Vec<usize> = Vec::new();
            for &p in &settings.pages {
                if !distinct.contains(&p) {
                    distinct.push(p);
                }
            }
            let bytes = print_raster::rasterize(doc, &distinct, raster, settings.content).map_err(EditError::Print)?;
            let pictures = pdfcraft_cos::Document::open(Arc::new(bytes)).map_err(|e| EditError::Print(e.to_string()))?;
            let remapped = print::Settings {
                pages: settings.pages.iter().map(|p| distinct.iter().position(|d| d == p).unwrap_or(0)).collect(),
                content: print::Content::Document,
                raster: None,
                ..settings.clone()
            };
            return pdfcraft_print::impose(&pictures, &remapped).map_err(|e| EditError::Print(e.to_string()));
        }
        let mut cos = match doc.editor.as_ref() {
            Some(e) => e.cos.clone(),
            None => {
                pdfcraft_cos::Document::open_with_password(doc.bytes.clone(), doc.password.as_deref()).map_err(|e| EditError::Write(e.to_string()))?
            }
        };
        // Comments and fields without an appearance print as the page shows them (and as Print
        // as Image already printed them): the vector print drew only appearance streams, so a
        // text box without one was on screen but not on paper. ISO 32000-2 §12.5.3: an
        // annotation with the Print flag is printed.
        if let Some(displayed) = crate::doc_state::guard_logged("drawing the print copy", || crate::document::as_displayed(&cos)).flatten() {
            cos = displayed;
        }
        // #3046: the layers print as they are shown. Once the Layers panel (or a set-layer
        // action) has changed one, the print copy's default configuration says which are on, so a
        // hidden layer stays off on paper too; untouched, the document's own configuration prints.
        // On top of either, the configuration's auto state for the Print event sets the layers it
        // names (`print_layer_states`), as printing does in a viewer (ISO 32000-2 §8.11.4.4).
        if let Some(printed) = print_layer_states(&cos, &doc.info.layers) {
            set_default_layer_state(&mut cos, &printed);
        } else if !doc.config.layers.is_empty() {
            set_default_layer_state(&mut cos, &doc.info.layers);
        }
        // Signature states as the screen shows them, so not when its display copy could not be
        // written. This copy is only printed, never saved.
        if doc.signatures.iter().any(|s| s.verdict_shown) {
            let _ = pdfcraft_sign::show_status_layers(&mut cos, &mut doc.signatures.to_vec(), &doc.captions);
        }
        let marked = self.stamp_print_copy(&mut cos, settings, marks, running)?;
        pdfcraft_print::impose(&cos, marked.as_ref().unwrap_or(settings)).map_err(|e| EditError::Print(e.to_string()))
    }

    /// Draws `running` and then `marks` on the printed pages of the print copy `cos`. Under Form
    /// fields only, the page content goes first and the returned settings print the rest as
    /// page content, so the text and marks still print; `None` keeps `settings`.
    fn stamp_print_copy(
        &self,
        cos: &mut pdfcraft_cos::Document,
        settings: &print::Settings,
        marks: Option<&crate::PrinterMarks>,
        running: Option<&crate::HeaderFooter>,
    ) -> Result<Option<print::Settings>, EditError> {
        if marks.is_none() && running.is_none() {
            return Ok(None);
        }
        let mut swapped = None;
        if settings.content == print::Content::FormFieldsOnly {
            pdfcraft_print::keep_printed(cos, print::Content::FormFieldsOnly);
            swapped = Some(print::Settings { content: print::Content::Document, ..settings.clone() });
        }
        let mut pages = settings.pages.clone();
        pages.sort_unstable();
        pages.dedup();
        if let Some(running) = running {
            let cx = pdfcraft_edit::Context { date: self.today() };
            refuse_too_wide(cos, &pages, running, &cx)?;
            pdfcraft_edit::add_header_footer(cos, &pages, running, false, &cx)?;
        }
        if let Some(marks) = marks {
            pdfcraft_edit::add_printer_marks(cos, &pages, marks, true)?;
        }
        Ok(swapped)
    }

    /// For each page, whether its text mostly runs bottom-to-top ([`pdfcraft_print::text_reads_up`]);
    /// only `pages` are read, the others are `false`.
    pub fn print_text_up(&self, id: DocId, pages: &[usize]) -> Vec<bool> {
        let Some(doc) = self.get(id) else { return Vec::new() };
        let cos = match doc.editor.as_ref() {
            Some(e) => e.cos.clone(),
            None => match pdfcraft_cos::Document::open_with_password(doc.bytes.clone(), doc.password.as_deref()) {
                Ok(c) => c,
                Err(_) => return Vec::new(),
            },
        };
        // The page tree is read once, and each page is looked up, not searched for, in `pages`.
        let mut out = vec![false; doc.info.pages.len()];
        let wanted: Vec<usize> = pages.iter().copied().filter(|&p| p < out.len()).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
        for (p, up) in wanted.iter().zip(pdfcraft_print::texts_read_up(&cos, &wanted)) {
            out[*p] = up;
        }
        out
    }

    /// Combine whole files, in order, into new PDF bytes (one bookmark per file).
    pub fn combine(&self, sources: &[(String, Arc<Vec<u8>>)]) -> Result<Arc<Vec<u8>>, EditError> {
        let docs = sources.iter().map(|(n, b)| open_source(n, b)).collect::<Result<Vec<_>, _>>()?;
        let named: Vec<(&str, &pdfcraft_cos::Document)> = sources.iter().map(|(n, _)| n.as_str()).zip(docs.iter()).collect();
        let out = pdfcraft_organize::combine(&named)?;
        self.write_new(&out)
    }

    /// Combine Files with a page range per file ("1-3, 6"; `None` or empty for all pages).
    pub fn combine_ranges(&self, sources: &[CombineSource]) -> Result<Arc<Vec<u8>>, EditError> {
        self.combine_unlocked(sources, &[])
    }

    /// Combine sources one at a time, in order (Create ▸ Multiple files), to the same result as
    /// [`Self::combine_ranges`]. Each item is a source's bookmark title, its PDF bytes (see
    /// [`Self::convert_to_pdf`]) and its page range (`None` for all pages). Items are pulled one at a
    /// time: a source is opened, its pages are copied into the result, and its bytes are released
    /// before the next item is read. So the number of sources is not limited, and one source's
    /// document is held at a time. An item's error stops the combine and is returned as it is.
    /// `Ok(None)` when there are no sources.
    pub fn combine_each<I, E>(&self, sources: I) -> Result<Option<Arc<Vec<u8>>>, E>
    where
        I: IntoIterator<Item = Result<CombineSource, E>>,
        E: From<EditError>,
    {
        let mut combiner = pdfcraft_organize::Combiner::new();
        let mut added = false;
        for source in sources {
            let (title, bytes, range) = source?;
            let doc = open_source(&title, &bytes)?;
            let range = range.as_deref().map(str::trim).filter(|r| !r.is_empty());
            let pages = match range {
                Some(r) => {
                    let n = pdfcraft_organize::page_count(&doc).map_err(EditError::from)?;
                    let p = pdfcraft_print::select_pages(n, Some(r), &[], pdfcraft_print::Subset::All, false)
                        .map_err(|e| EditError::Print(format!("{title}: {e}")))?;
                    Some(p)
                }
                None => None,
            };
            combiner.add(&title, &doc, pages.as_deref()).map_err(EditError::from)?;
            added = true;
        }
        if !added {
            return Ok(None);
        }
        let out = combiner.finish().map_err(EditError::from)?;
        Ok(Some(self.write_new(&out)?))
    }

    /// [`Self::combine_ranges`] with the password each encrypted source is opened with, by
    /// position (missing or `None`: no password). The result is not encrypted.
    pub fn combine_unlocked(&self, sources: &[CombineSource], passwords: &[Option<&str>]) -> Result<Arc<Vec<u8>>, EditError> {
        Ok(self.combine_unlocked_reporting(sources, passwords, pdfcraft_organize::FieldConflicts::Rename)?.bytes)
    }

    /// The pre-flight over byte sources: what combining them, in order, would rename in each one
    /// (whole files; page ranges are the combine's to apply). A source that cannot be opened
    /// previews as nothing — its row already says why it cannot be combined.
    pub fn combine_field_conflicts(&self, sources: &[CombineSource], passwords: &[Option<&str>]) -> Vec<Vec<(String, String)>> {
        let docs: Vec<Option<pdfcraft_cos::Document>> =
            sources.iter().enumerate().map(|(i, (n, b, _))| open_source_with(n, b, passwords.get(i).copied().flatten()).ok()).collect();
        let refs: Vec<&pdfcraft_cos::Document> = docs.iter().filter_map(Option::as_ref).collect();
        let mut opened = pdfcraft_organize::combine_field_conflicts(&refs).into_iter();
        // One preview per source, in step with it: a file that cannot be opened has none.
        docs.iter().map(|d| if d.is_some() { opened.next().unwrap_or_default() } else { Default::default() }).collect()
    }

    /// [`Self::combine_unlocked`] reporting what the conflict resolution renamed.
    pub fn combine_unlocked_reporting(
        &self,
        sources: &[CombineSource],
        passwords: &[Option<&str>],
        field_conflicts: pdfcraft_organize::FieldConflicts,
    ) -> Result<Combined, EditError> {
        let docs = sources
            .iter()
            .enumerate()
            .map(|(i, (n, b, _))| open_source_with(n, b, passwords.get(i).copied().flatten()))
            .collect::<Result<Vec<_>, _>>()?;
        let mut pages = Vec::with_capacity(docs.len());
        for ((name, _, range), d) in sources.iter().zip(&docs) {
            let range = range.as_deref().map(str::trim).filter(|r| !r.is_empty());
            pages.push(match range {
                Some(r) => {
                    let n = pdfcraft_organize::page_count(d)?;
                    let p = pdfcraft_print::select_pages(n, Some(r), &[], pdfcraft_print::Subset::All, false)
                        .map_err(|e| EditError::Print(format!("{name}: {e}")))?;
                    Some(p)
                }
                None => None,
            });
        }
        let named: Vec<(&str, &pdfcraft_cos::Document, Option<&[usize]>)> =
            sources.iter().zip(docs.iter()).zip(&pages).map(|(((n, _, _), d), p)| (n.as_str(), d, p.as_deref())).collect();
        let out = pdfcraft_organize::combine_selected_with(&named, field_conflicts)?;
        let bytes = self.write_new(&out.doc)?;
        Ok(Combined { bytes, renamed_fields: out.renamed_fields })
    }

    /// [`Self::combine_unlocked`] where sources with the same `groups` key (by position) are one
    /// file split into several runs placed apart: each file is opened and copied once, so it keeps
    /// one bookmark, and its links between its own pages and its fields whole across its runs; its
    /// attachments come along when its runs use all of its pages (see
    /// `pdfcraft_organize::combine_grouped`). A group's later sources use its first source's bytes
    /// and password; a source without a key is a file of its own.
    pub fn combine_grouped(&self, sources: &[CombineSource], groups: &[u64], passwords: &[Option<&str>]) -> Result<Arc<Vec<u8>>, EditError> {
        Ok(self.combine_grouped_reporting(sources, groups, passwords, pdfcraft_organize::FieldConflicts::Rename)?.bytes)
    }

    /// [`Self::combine_grouped`] reporting what the conflict resolution renamed.
    pub fn combine_grouped_reporting(
        &self,
        sources: &[CombineSource],
        groups: &[u64],
        passwords: &[Option<&str>],
        field_conflicts: pdfcraft_organize::FieldConflicts,
    ) -> Result<Combined, EditError> {
        let (mut keys, mut docs, mut file): (Vec<Option<u64>>, Vec<pdfcraft_cos::Document>, Vec<usize>) = (Vec::new(), Vec::new(), Vec::new());
        for (i, (name, bytes, _)) in sources.iter().enumerate() {
            let key = groups.get(i).copied();
            let known = key.and_then(|k| keys.iter().position(|g| *g == Some(k)));
            let at = match known {
                Some(at) => at,
                None => {
                    docs.push(open_source_with(name, bytes, passwords.get(i).copied().flatten())?);
                    keys.push(key);
                    docs.len() - 1
                }
            };
            file.push(at);
        }
        let mut pages = Vec::with_capacity(sources.len());
        for ((name, _, range), at) in sources.iter().zip(&file) {
            let range = range.as_deref().map(str::trim).filter(|r| !r.is_empty());
            let Some(d) = docs.get(*at) else { return Err(EditError::Write(format!("{name}: not opened"))) };
            pages.push(match range {
                Some(r) => {
                    let n = pdfcraft_organize::page_count(d)?;
                    let p = pdfcraft_print::select_pages(n, Some(r), &[], pdfcraft_print::Subset::All, false)
                        .map_err(|e| EditError::Print(format!("{name}: {e}")))?;
                    Some(p)
                }
                None => None,
            });
        }
        let mut runs: Vec<pdfcraft_organize::Run<'_>> = Vec::with_capacity(sources.len());
        for (((name, _, _), at), p) in sources.iter().zip(&file).zip(&pages) {
            let Some(d) = docs.get(*at) else { return Err(EditError::Write(format!("{name}: not opened"))) };
            runs.push((*at, name.as_str(), d, p.as_deref()));
        }
        let out = pdfcraft_organize::combine_grouped_with(&runs, field_conflicts)?;
        let bytes = self.write_new(&out.doc)?;
        Ok(Combined { bytes, renamed_fields: out.renamed_fields })
    }

    /// New PDF bytes containing copies of `pages` of the document (Extract Pages).
    pub fn extract(&self, id: DocId, pages: &[usize]) -> Result<Arc<Vec<u8>>, EditError> {
        let src = self.cos(id)?;
        if src.permissions().is_some_and(|p| !p.extract_pages()) {
            return Err(EditError::NotPermitted("extracting pages"));
        }
        let out = pdfcraft_organize::extract_pages(src, pages)?;
        self.write_new(&out)
    }

    /// A new one-page PDF holding `view_rect` of page `page` (points from the top-left of the
    /// displayed page, as a rectangle drawn on screen gives it), with everything outside it removed from
    /// the file. The document itself is not changed. Needs the permission to extract pages.
    pub fn region_pdf(&self, id: DocId, page: usize, view_rect: [f64; 4]) -> Result<(Arc<Vec<u8>>, pdfcraft_region::RegionReport), EditError> {
        let src = self.cos(id)?;
        if src.permissions().is_some_and(|p| !p.extract_pages()) {
            return Err(EditError::NotPermitted("saving an area of a page"));
        }
        let info = self.get(id).and_then(|d| d.info.pages.get(page)).ok_or(pdfcraft_region::RegionError::NoSuchPage(page))?;
        // A rectangle too large or not finite for f32 becomes infinite and is refused as an invalid area.
        let [x0, y0, x1, y1] = view_rect.map(|v| v as f32);
        let u = info.view_rect_to_user([x0, y0, x1, y1]);
        // The page as it is shown, as the print copy has it: fields drawn from their values and
        // comments with no appearance drawn, then every layer as it stands on screen (the View
        // usage rules included, whether or not the Layers panel was touched).
        let mut shown = std::borrow::Cow::Borrowed(src);
        if let Some(displayed) = crate::doc_state::guard_logged("drawing the area's page", || crate::document::as_displayed(src)).flatten() {
            shown = std::borrow::Cow::Owned(displayed);
        }
        if let Some(doc) = self.get(id).filter(|d| !d.info.layers.is_empty()) {
            set_default_layer_state(shown.to_mut(), &doc.info.layers);
        }
        let (out, report) = pdfcraft_region::extract_region(&shown, page, u.map(f64::from))?;
        Ok((self.write_new(&out)?, report))
    }

    /// New PDF bytes containing copies of `pages` from `bytes` (e.g. pages copied to the page
    /// clipboard), authenticated with `password` if encrypted and enforcing document assembly
    /// permissions.
    pub fn extract_from_bytes(&self, name: &str, bytes: &Arc<Vec<u8>>, password: Option<&str>, pages: &[usize]) -> Result<Arc<Vec<u8>>, EditError> {
        let src = open_source_with(name, bytes, password)?;
        let out = pdfcraft_organize::extract_pages(&src, pages)?;
        self.write_new(&out)
    }

    /// Split the document into several new PDFs.
    pub fn split(&self, id: DocId, by: &pdfcraft_organize::SplitBy) -> Result<Vec<SplitPart>, EditError> {
        let src = self.cos(id)?;
        if src.permissions().is_some_and(|p| !p.extract_pages()) {
            return Err(EditError::NotPermitted("splitting the document"));
        }
        let n = pdfcraft_organize::page_count(src)?;
        pdfcraft_organize::split_ranges(n, by)
            .into_iter()
            .map(|r| {
                let doc = pdfcraft_organize::extract_pages(src, &r.clone().collect::<Vec<_>>())?;
                Ok((r.start + 1, r.end, self.write_new(&doc)?))
            })
            .collect()
    }

    /// Split into parts of at most `max_bytes` each (Acrobat's "File size"): pages are taken in
    /// order while their size (as single-page files, an over-estimate because shared fonts and
    /// images count once per part) fits; a page larger than the limit is a part of its own.
    pub fn split_by_size(&self, id: DocId, max_bytes: usize) -> Result<Vec<SplitPart>, EditError> {
        let src = self.cos(id)?;
        if src.permissions().is_some_and(|p| !p.extract_pages()) {
            return Err(EditError::NotPermitted("splitting the document"));
        }
        let n = pdfcraft_organize::page_count(src)?;
        let mut cuts = Vec::new();
        let mut used = 0usize;
        for p in 0..n {
            let size = self.write_unchecked(&pdfcraft_organize::extract_pages(src, &[p])?)?.len();
            if used > 0 && used + size > max_bytes {
                cuts.push(p);
                used = 0;
            }
            used += size;
        }
        self.split(id, &pdfcraft_organize::SplitBy::Before(cuts))
    }

    /// The document's object model, for copying its pages out: refused when its page tree is not
    /// the one shown ([`crate::document::Document::check_page_tree`]).
    fn cos(&self, id: DocId) -> Result<&pdfcraft_cos::Document, EditError> {
        let doc = self.get(id).ok_or(EditError::NoDocument)?;
        doc.check_page_tree()?;
        doc.editor.as_ref().map(|e| &e.cos).ok_or_else(|| EditError::ReadOnly(doc.read_only_reason.clone().unwrap_or_default()))
    }

    /// A new file (Combine, Extract, Split, Create) as bytes, checked like a save before anyone
    /// writes it (#1698, #2166): it reopens, and shows the pages it was built from.
    pub(crate) fn write_new(&self, doc: &pdfcraft_cos::Document) -> Result<Arc<Vec<u8>>, EditError> {
        let bytes = self.write_unchecked(doc)?;
        let expected = pdfcraft_organize::page_count(doc)?;
        check_reopens(&bytes, None, None, Some(expected))?;
        Ok(bytes)
    }

    /// [`Self::write_new`] without the check, for bytes nobody writes: measuring a part's size.
    /// Like a save, a new file never carries a typed Password-field value (#3926): Extract and
    /// Split copy the fields of the pages they take.
    fn write_unchecked(&self, doc: &pdfcraft_cos::Document) -> Result<Arc<Vec<u8>>, EditError> {
        let opts = SaveOptions { mod_date: self.now().map(pdfcraft_cos::pdf_date), ..SaveOptions::default() };
        let doc = writable(doc)?;
        write_full(&doc, &opts).map(Arc::new).map_err(|e| EditError::Write(e.to_string()))
    }
}
