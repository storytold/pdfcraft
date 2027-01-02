use super::scale::scale_pages;
use super::{
    AddedContent, Arc, Edit, EditError, FieldValue, ImageEdit, NewAnnotation, Shape, a11y, copy_image, decode_data_file, embed_image, fit_picture,
    image_content_type, is_xfa_data_file, js, mark_source, measure, model_poster, strip_xfa, unrestricted, xfa, xfa_after_data_change,
};
use crate::SourceProblem;
use crate::sources::{comment_source, import_pdf_comments};
use pdfcraft_content::Matrix;

/// Whether the opening password allows an edit (§7.6.4.2, Table 22).
pub(crate) fn check_permission(edit: &Edit, p: &pdfcraft_cos::Permissions) -> Result<(), EditError> {
    match edit {
        Edit::RotatePages { .. }
        | Edit::DeletePages { .. }
        | Edit::MovePages { .. }
        | Edit::ReversePages { .. }
        | Edit::InsertBlankPage { .. }
        | Edit::DuplicatePages { .. }
        | Edit::SpawnTemplate { .. }
        | Edit::SetTemplateHidden { .. }
        | Edit::ReplacePages { .. }
        | Edit::SetPageBox { .. }
        | Edit::SetTransition { .. }
        | Edit::InsertPagesFrom { .. }
        // "Assemble the document: insert, rotate or delete pages and create bookmarks" (Table 22).
        | Edit::AddBookmark { .. }
        | Edit::RenameBookmark { .. }
        | Edit::DeleteBookmark { .. }
        | Edit::MoveBookmark { .. }
        | Edit::SetBookmarkPage { .. }
        | Edit::SetBookmarkColor { .. }
        | Edit::SetBookmarkStyle { .. }
        | Edit::ImportBookmarks { .. }
        | Edit::NumberPages { .. } => {
            if p.assemble() {
                Ok(())
            } else {
                Err(EditError::NotPermitted("page changes"))
            }
        }
        // Creates bookmarks (assembly), and their titles are the document's text, copied out of it
        // (Table 22, bit 5), as an export of it would be.
        Edit::BookmarksFromTextStyles { .. } | Edit::BookmarksFromStructure => {
            if !p.assemble() {
                Err(EditError::NotPermitted("page changes"))
            } else if !p.copy() {
                Err(EditError::NotPermitted("copying text and images"))
            } else {
                Ok(())
            }
        }
        Edit::AddMeasurement(_)
        | Edit::AddAnnotation(_)
        | Edit::PasteComments { .. }
        | Edit::AddCustomStamp { .. }
        | Edit::AddModel3d { .. }
        | Edit::DeleteAnnotation { .. }
        | Edit::SetAnnotationContents { .. }
        | Edit::ReplyToAnnotation { .. }
        | Edit::SetAnnotationStatus { .. }
        | Edit::MarkAnnotation { .. }
        | Edit::ReplaceText { .. }
        | Edit::EraseInk { .. }
        | Edit::LockAnnotation { .. }
        | Edit::MoveAnnotation { .. }
        | Edit::ReshapeAnnotation { .. }
        | Edit::SetAnnotationPopup { .. }
        | Edit::SetMarkupRange { .. }
        | Edit::ResizeAnnotation { .. }
        | Edit::StyleAnnotation { .. }
        | Edit::FillAnnotation { .. }
        | Edit::PartOpacity { .. }
        | Edit::FontSizeAnnotation { .. }
        | Edit::BorderColorAnnotation { .. }
        | Edit::BorderShapeAnnotation { .. }
        | Edit::SetAnnotationInfo { .. }
        | Edit::SetMeasurementScale { .. }
        | Edit::MeasurementGroup(_) => {
            if p.annotate() {
                Ok(())
            } else {
                Err(EditError::NotPermitted("comments"))
            }
        }
        Edit::SetFieldValue { .. } | Edit::ResetForm { .. } | Edit::SetFieldImage { .. } | Edit::SetFieldImageTarget { .. } | Edit::ApplyScriptChanges { .. } | Edit::XfaEvent { .. } => {
            if p.fill_forms() {
                Ok(())
            } else {
                Err(EditError::NotPermitted("filling in form fields"))
            }
        }
        // An import brings in field values, comments or both, which Table 22 allows by their own
        // bits: filling in existing fields (bit 9, or 6), comments (bit 6). Changes to the
        // document (bit 4) allow either, as they always have here. It goes ahead when any of them
        // is set, and what it brought in is checked once the file is read ([`check_import_permission`]).
        Edit::ImportData { .. } => {
            if p.modify() || p.fill_forms() || p.annotate() {
                Ok(())
            } else {
                Err(EditError::NotPermitted("importing form data or comments"))
            }
        }
        Edit::Protect(_) | Edit::RemoveProtection => {
            if unrestricted(p) {
                Ok(())
            } else {
                Err(EditError::NotPermitted("changing security"))
            }
        }
        // Converting the appearances of comments and form fields changes them too, which
        // content changes alone do not allow.
        Edit::ConvertColours { settings, .. } if settings.annotations && !(p.modify() && p.annotate()) => {
            Err(EditError::NotPermitted(if p.modify() { "comments" } else { "changes to the document" }))
        }
        // Scaling moves the comments on the pages with their content.
        Edit::ScalePages { .. } if !(p.modify() && p.annotate()) => {
            Err(EditError::NotPermitted(if p.modify() { "comments" } else { "changes to the document" }))
        }
        // Spots in the appearances of comments and form fields are converted too.
        Edit::ConvertSpotsToProcess { .. } if !(p.modify() && p.annotate()) => {
            Err(EditError::NotPermitted(if p.modify() { "comments" } else { "changes to the document" }))
        }
        // Converting to PDF/A takes the encryption off (PDF/A forbids it), so on an encrypted
        // document it is a change of security (#3921).
        Edit::ConvertPdfA { .. } => {
            if unrestricted(p) {
                Ok(())
            } else {
                Err(EditError::NotPermitted("removing the encryption, which PDF/A forbids"))
            }
        }
        Edit::SetInfo { .. }
        | Edit::AddHeaderFooter { .. }
        | Edit::UpdateHeaderFooter { .. }
        | Edit::AddPrinterMarks { .. }
        | Edit::AddWatermark { .. }
        | Edit::AddBackground { .. }
        | Edit::RemoveMarks { .. }
        | Edit::RemoveBates
        | Edit::AddField { .. }
        | Edit::ApplyRedactions { .. }
        | Edit::AddText { .. }
        | Edit::AddImage { .. }
        | Edit::UpdateContent { .. }
        | Edit::MoveObjects { .. }
        | Edit::DeleteObjects { .. }
        | Edit::DeleteContent { .. }
        | Edit::ReplaceImage { .. }
        | Edit::PasteContent { .. }
        | Edit::PasteObjects { .. }
        | Edit::ClearRedactions
        | Edit::RemoveHidden { .. }
        | Edit::AddLink { .. }
        | Edit::SetLink { .. }
        | Edit::DeleteLink { .. }
        | Edit::RemoveLinks { .. }
        | Edit::AddLinks { .. }
        | Edit::Sanitize
        | Edit::XfaToStatic
        | Edit::SetFieldProps { .. }
        | Edit::DeleteField { .. }
        | Edit::DeleteWidget { .. }
        | Edit::DuplicateField { .. }
        | Edit::CopyField { .. }
        | Edit::PasteField { .. }
        | Edit::SetTabOrder { .. }
        | Edit::MoveInTabOrder { .. }
        | Edit::SetCalculationOrder { .. }
        | Edit::SetInitialView(_)
        | Edit::FixHairlines { .. }
        | Edit::RenameInk { .. }
        | Edit::AddAttachment { .. }
        | Edit::DeleteAttachment { .. }
        | Edit::ConvertColours { .. }
        | Edit::ConvertSpotsToProcess { .. }
        | Edit::EditAttachmentDescription { .. }
        | Edit::AutoTagText
        | Edit::SetAltText { .. }
        | Edit::AutoTagFormFields
        | Edit::SetTagProperty { .. }
        | Edit::MoveTag { .. }
        | Edit::MarkDecorative { .. }
        | Edit::MarkTagArtifact { .. }
        | Edit::MarkUntaggedArtifact { .. }
        | Edit::LayoutTableToBlocks { .. }
        | Edit::AddOcrText { .. }
        | Edit::EnhanceScan { .. }
        | Edit::SetDocumentScript { .. }
        | Edit::SetFieldScript { .. }
        | Edit::RemoveStandardId { .. }
        | Edit::UnembedFonts { .. }
        | Edit::EditTextLine { .. }
        | Edit::EditTextBlock { .. }
        | Edit::PrepareText { .. }
        | Edit::RegisterTextFont { .. }
        | Edit::EditPageImage { .. }
        | Edit::Flatten { .. }
        | Edit::FlattenFillSign
        // It changes the pages' content, not only which pages there are (Table 22, bit 4).
        | Edit::ScalePages { .. } => {
            if p.modify() {
                Ok(())
            } else {
                Err(EditError::NotPermitted("changes to the document"))
            }
        }
        Edit::Batch { edits, .. } => edits.iter().try_for_each(|e| check_permission(e, p)),
    }
}

/// Whether the opening password (`None`: no restrictions) allows what an import brought in
/// (Table 22): field values need filling in forms (bits 9 or 6), comments need bit 6; changes to
/// the document (bit 4) allow both, as [`check_permission`] allowed any import before it judged
/// them apart. A file holding both is refused as a whole where either part is.
fn check_import_permission(p: Option<&pdfcraft_cos::Permissions>, comments: bool, fields: bool) -> Result<(), EditError> {
    let Some(p) = p else { return Ok(()) };
    if comments && !(p.annotate() || p.modify()) {
        return Err(EditError::NotPermitted("comments"));
    }
    if fields && !(p.fill_forms() || p.modify()) {
        return Err(EditError::NotPermitted("filling in form fields"));
    }
    Ok(())
}

/// The comments on the document's pages when the opening password allows neither comments nor
/// changes to the document (Table 22, bits 6 and 4), for [`keep_comments`]; `None` otherwise.
pub(crate) fn comments_without_permission(
    p: Option<&pdfcraft_cos::Permissions>,
    doc: &pdfcraft_cos::Document,
) -> Option<std::collections::HashSet<pdfcraft_cos::ObjRef>> {
    p.filter(|p| !(p.annotate() || p.modify())).map(|_| page_comments(doc))
}

/// Refuses an edit that removed one of the comments `before` held ([`comments_without_permission`]).
pub(crate) fn keep_comments(before: Option<std::collections::HashSet<pdfcraft_cos::ObjRef>>, doc: &pdfcraft_cos::Document) -> Result<(), EditError> {
    match before {
        Some(before) if !before.is_subset(&page_comments(doc)) => {
            Err(EditError::NotPermitted("removing its comments, which laying the form out again for this data would do"))
        }
        _ => Ok(()),
    }
}

/// The comments on the document's pages: every annotation in a page's `/Annots` other than a
/// widget or a link, by object.
fn page_comments(doc: &pdfcraft_cos::Document) -> std::collections::HashSet<pdfcraft_cos::ObjRef> {
    let mut out = std::collections::HashSet::new();
    for page in pdfcraft_model::pages(doc) {
        let Some(annots) = page.dict.get(b"Annots").map(|a| doc.resolve(a)) else { continue };
        for a in annots.as_array().map(Vec::as_slice).unwrap_or_default() {
            let pdfcraft_cos::Object::Ref(r) = a else { continue };
            let subtype = doc.get(*r).as_dict().and_then(|d| d.name(b"Subtype").map(<[u8]>::to_vec));
            if !matches!(subtype.as_deref(), Some(b"Widget" | b"Link")) {
                out.insert(*r);
            }
        }
    }
    out
}

/// What a comment import left out of comments it did import (an appearance it could not read),
/// in the repair log as one line: said, not slipped in. The first five are named, each in at
/// most [`SKIPPED_CHARS`] characters with control characters escaped (a name from the file
/// holding a line break would otherwise read as a repair of its own).
fn note_skipped(doc: &mut pdfcraft_cos::Document, report: &pdfcraft_xfdf::Report) {
    if report.skipped.is_empty() {
        return;
    }
    let shown: Vec<String> = report.skipped.iter().take(5).map(|s| skipped_text(s)).collect();
    let more = report.skipped.len().saturating_sub(shown.len());
    let more = if more > 0 { format!("; and {more} more") } else { String::new() };
    doc.note_repair(format!(
        "imported {} comment{} without the appearance the file gave {} (PdfCraft draws it where it can; it may look different or not show): {}{more}",
        report.skipped.len(),
        if report.skipped.len() == 1 { "" } else { "s" },
        if report.skipped.len() == 1 { "it" } else { "them" },
        shown.join("; ")
    ));
}

/// The comments whose actions an import did not carry in (an action can run code or open a file),
/// in the repair log as one line of their own: the comments themselves were imported.
fn note_actions_dropped(doc: &mut pdfcraft_cos::Document, report: &pdfcraft_xfdf::Report) {
    let count = report.actions_dropped.len();
    if count == 0 {
        return;
    }
    let shown: Vec<String> = report.actions_dropped.iter().take(5).map(|s| skipped_text(s)).collect();
    let more = if count > shown.len() { format!("; and {} more", count - shown.len()) } else { String::new() };
    doc.note_repair(format!(
        "didn't import the actions of {count} comment{} (an action can run code or open a file): {}{more}",
        if count == 1 { "" } else { "s" },
        shown.join("; ")
    ));
}

/// Up to the first five of `names`, quoted and joined, then how many more there are.
fn listed_names(names: &[String]) -> String {
    let shown: Vec<String> = names.iter().take(5).map(|n| format!("\"{}\"", skipped_text(n))).collect();
    match names.len().saturating_sub(shown.len()) {
        0 => shown.join(", "),
        more => format!("{}; and {more} more", shown.join(", ")),
    }
}

/// What a form-data import took from a file that also gave values the form refused (a value its
/// field can't hold, such as an option it doesn't list): the repair log names the fields, so a
/// partial import is said, not slipped in.
fn note_rejected(doc: &mut pdfcraft_cos::Document, report: &pdfcraft_xfdf::Report) {
    if report.rejected.is_empty() {
        return;
    }
    let count = report.rejected.len();
    doc.note_repair(format!(
        "imported form data without the value{} the form refused for {}",
        if count == 1 { "" } else { "s" },
        listed_names(&report.rejected)
    ));
}

/// At most this many characters of one skipped comment's description in the repair log.
const SKIPPED_CHARS: usize = 200;

/// `s` for one line of the repair log: control characters and line separators escaped, cut to
/// [`SKIPPED_CHARS`] characters.
fn skipped_text(s: &str) -> String {
    let mut out = String::new();
    for (n, c) in s.chars().enumerate() {
        if n == SKIPPED_CHARS {
            out.push('…');
            break;
        }
        if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

/// Dates and unique ids stamped onto what an edit creates.
pub(crate) struct EditCtx {
    /// Field scripts run (`None`: JavaScript is off) and what they produced.
    pub(crate) js: Option<js::JsRunner>,
    defer_reset_callbacks: bool,
    /// A laid-out XFA form's template (`None`: not an XFA form, or JavaScript is off) and what
    /// its scripts produced.
    pub(crate) xfa: Option<Arc<pdfcraft_xfa::model::Template>>,
    pub(crate) xfa_out: js::JsOutput,
    /// The datasets stream this edit wrote (later writes in the edit replace it in place).
    pub(crate) xfa_datasets: Option<pdfcraft_cos::ObjRef>,
    /// A form script ran too long and was abandoned: the document's scripts go off.
    pub(crate) xfa_ran_away: bool,
    /// An XFA enter or exit event whose scripts changed nothing: no edit to keep.
    pub(crate) xfa_unchanged: bool,
    /// What the XFA scripts' time limits are multiplied by ([`Session::with_xfa_time_scale`]).
    pub(crate) xfa_time_scale: u32,
    /// The answers the edit's XFA event takes ([`Session::xfa_answers`](crate::Session)).
    pub(crate) xfa_answers: xfa::XfaAnswers,
    /// The form's scripts or new data laid it out again: its pages and widgets were replaced.
    pub(crate) xfa_relaid: bool,
    /// A reset changed a drawn or embedded non-widget XFA field: lay the form out again once
    /// calculations have run.
    pub(crate) xfa_needs_relayout: bool,
    /// Resolved widget targets written by each named `Edit::ResetForm` on a laid-out XFA form,
    /// in execution order, so `finish_edit` shares reset values across `match="global"` copies
    /// in exact batch order.
    pub(crate) xfa_reset_written: std::collections::VecDeque<Vec<crate::xfa_form::WrittenField>>,
    /// Shared widget copies that refused a reset value from a non-widget copy; skipped when
    /// syncing datasets so their stale value does not overwrite the reset.
    pub(crate) xfa_reset_skipped: std::collections::HashSet<pdfcraft_cos::ObjRef>,
    pub(crate) xfa_instances_removed: Vec<String>,
    /// The edit took the XFA out of the form: what went with it, for the document's warnings.
    pub(crate) xfa_removed: Vec<String>,
    /// Pages in the document, for `xfa.layout.pageCount()`.
    pub(crate) pages: usize,
    /// Whether the viewer highlights form fields, for `app.runtimeHighlight`.
    pub(crate) highlight: bool,
    pub(crate) date: Option<String>,
    /// Today in local time, for date tokens.
    pub(crate) today: (i64, u32, u32),
    pub(crate) seed: u64,
    pub(crate) count: u64,
    /// Platform CSPRNG (`getrandom::fill`). Tests replace it so Protect can fail closed.
    pub(crate) rng: fn(&mut [u8]) -> Result<(), getrandom::Error>,
    /// Fields the edit renamed to keep imported names separate (old → new), for the repair
    /// log and the undo label.
    pub(crate) renamed_fields: Vec<(String, String)>,
    /// The overlay streams the edit's applied redactions added, which alone the renderer's check
    /// leaves out.
    pub(crate) redaction_overlays: Vec<pdfcraft_cos::ObjRef>,
    /// The marks the edit's applied redactions took out (a batch's included), as they were when
    /// each apply ran, for the renderer's check.
    /// Each applied mark with the page object it was drawn on, which a later page move changes the
    /// index of but not the identity.
    pub(crate) redaction_marks: Vec<(pdfcraft_cos::ObjRef, pdfcraft_redact::Mark)>,
    /// What the edit's applied redactions left as it was that still holds the removed text.
    pub(crate) redaction_elsewhere: Option<pdfcraft_redact::Elsewhere>,
    /// What became of the PDF/A and PDF/UA identification when the edit's applied redactions
    /// removed the catalog's XMP packet.
    pub(crate) redaction_identification: pdfcraft_redact::Identification,
    /// What [`Edit::PrepareText`] prepared, repaired and left grouped, for
    /// [`Session::prepare_text`](crate::Session::prepare_text).
    pub(crate) prepared: Option<pdfcraft_edit::text::forms::Preparation>,
    /// What [`Edit::UnembedFonts`] did to each font, for
    /// [`Session::unembed_fonts`](crate::Session::unembed_fonts).
    pub(crate) unembedded: Option<pdfcraft_optimize::unembed::Plan>,
    /// What the opening password allows (`None`: no restrictions): an import is checked against
    /// it by what it brought in ([`check_import_permission`]).
    pub(crate) permissions: Option<pdfcraft_cos::Permissions>,
}

impl EditCtx {
    /// The field highlight (`app.runtimeHighlight`) the edit's next script reads: the field
    /// scripts' runner holds it while there is one (its scripts change it there), else the edit.
    pub(crate) fn highlight(&self) -> bool {
        self.js.as_ref().map_or(self.highlight, |js| js.doc.runtime_highlight)
    }

    /// A script changed the field highlight: both script runtimes of the edit read the new one,
    /// so a later edit of a batch sees it whichever kind of script it runs.
    pub(crate) fn set_highlight(&mut self, on: bool) {
        self.highlight = on;
        if let Some(js) = self.js.as_mut() {
            js.doc.runtime_highlight = on;
        }
    }

    /// The context for one edit: `now` (the session's clock) dates it, and with `salt` seeds the
    /// ids it makes.
    pub(crate) fn new(now: Option<i64>, salt: u64) -> Self {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64 ^ salt;
        if let Some(t) = now {
            seed ^= (t as u64).rotate_left(17);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if now.is_some() {
            // Real clock: mix in sub-second time so ids from two sessions don't collide.
            seed ^= std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos() as u64).unwrap_or(0) << 32;
        }
        Self {
            js: None,
            defer_reset_callbacks: false,
            xfa: None,
            xfa_out: Default::default(),
            xfa_datasets: None,
            xfa_ran_away: false,
            xfa_unchanged: false,
            xfa_time_scale: 1,
            xfa_answers: Default::default(),
            xfa_relaid: false,
            xfa_needs_relayout: false,
            xfa_reset_written: std::collections::VecDeque::new(),
            xfa_reset_skipped: std::collections::HashSet::new(),
            xfa_instances_removed: Vec::new(),
            xfa_removed: Vec::new(),
            pages: 0,
            highlight: false,
            date: now.map(pdfcraft_cos::pdf_date),
            today: (1970, 1, 1),
            seed,
            count: 0,
            rng: getrandom::fill,
            renamed_fields: Vec::new(),
            redaction_overlays: Vec::new(),
            redaction_marks: Vec::new(),
            redaction_elsewhere: None,
            redaction_identification: pdfcraft_redact::Identification::default(),
            prepared: None,
            unembedded: None,
            permissions: None,
        }
    }

    /// 32 bytes of entropy for new encryption keys, salts and generated owner passwords from the
    /// platform CSPRNG. Fails closed when secure randomness is unavailable.
    fn entropy(&mut self) -> Result<[u8; 32], EditError> {
        let mut out = [0u8; 32];
        (self.rng)(&mut out).map_err(|e| EditError::Protection(format!("no secure randomness available: {e}")))?;
        if out == [0u8; 32] {
            return Err(EditError::Protection("no secure randomness available".into()));
        }
        Ok(out)
    }

    /// A fresh `/NM`: a random-looking UUID (version 4 layout) from a splitmix64 stream.
    pub(crate) fn meta(&mut self) -> pdfcraft_annot::Meta {
        let mut next = || {
            self.count += 1;
            let mut z = self.seed.wrapping_add(self.count.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        let (a, b) = (next(), next());
        let id = format!(
            "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
            a >> 32,
            (a >> 16) & 0xffff,
            a & 0xfff,
            0x8000 | (b >> 48) & 0x3fff,
            b & 0xffff_ffff_ffff
        );
        pdfcraft_annot::Meta { date: self.date.clone(), id }
    }
}

fn run_edit_page_image(doc: &mut pdfcraft_cos::Document, page: usize, index: usize, change: &ImageEdit) -> Result<(), EditError> {
    match change {
        ImageEdit::Move(to) if !to.iter().all(|v| v.is_finite()) => {
            return Err(EditError::Edit(pdfcraft_edit::EditError::Invalid("invalid position".into())));
        }
        ImageEdit::Transform(t) => {
            let [a, b, c, d, _, _] = *t;
            let determinant = a * d - b * c;
            if !t.iter().all(|v| v.is_finite()) || !determinant.is_finite() || determinant.abs() < 1e-9 {
                return Err(EditError::Edit(pdfcraft_edit::EditError::Invalid("the image transform must be finite and nonsingular".into())));
            }
        }
        ImageEdit::Crop(keep) if !keep.iter().all(|v| v.is_finite()) => {
            return Err(EditError::Edit(pdfcraft_edit::EditError::Invalid("invalid crop".into())));
        }
        _ => {}
    }
    let img = pdfcraft_edit::page_images(doc, page)?
        .into_iter()
        .nth(index)
        .ok_or_else(|| EditError::Edit(pdfcraft_edit::EditError::Invalid(format!("page {} has no image {}", page + 1, index + 1))))?;
    let c = match change {
        ImageEdit::Move(to) => pdfcraft_edit::ImageChange::Transform(pdfcraft_edit::rect_to_rect(img.rect, *to)),
        ImageEdit::Transform(t) => pdfcraft_edit::ImageChange::Transform(*t),
        ImageEdit::Rotate(q) => {
            pdfcraft_edit::ImageChange::Transform(pdfcraft_edit::turn_about_centre(img.visible_rect.unwrap_or(img.rect), *q, false, false))
        }
        ImageEdit::RotateBy(degrees) => {
            let t = pdfcraft_edit::turn_by_degrees(img.visible_rect.unwrap_or(img.rect), *degrees)
                .ok_or_else(|| EditError::Edit(pdfcraft_edit::EditError::Invalid("the rotation angle must be a finite number".into())))?;
            pdfcraft_edit::ImageChange::Transform(t)
        }
        ImageEdit::Flip { horizontal } => pdfcraft_edit::ImageChange::Transform(pdfcraft_edit::turn_about_centre(
            img.visible_rect.unwrap_or(img.rect),
            0,
            *horizontal,
            !*horizontal,
        )),
        ImageEdit::Replace { name, bytes } => {
            if img.is_form {
                return Err(EditError::Edit(pdfcraft_edit::EditError::Invalid("grouped Form artwork cannot be replaced with a bitmap".into())));
            }
            pdfcraft_edit::ImageChange::Replace(embed_image(doc, name, bytes)?.0)
        }
        ImageEdit::Crop(keep) => pdfcraft_edit::ImageChange::Crop(*keep),
        ImageEdit::Delete => pdfcraft_edit::ImageChange::Delete,
        ImageEdit::Arrange(order) => pdfcraft_edit::ImageChange::Arrange(*order),
        ImageEdit::RemoveCrop => pdfcraft_edit::ImageChange::RemoveCrop,
        ImageEdit::Ungroup => pdfcraft_edit::ImageChange::Ungroup,
        ImageEdit::Opacity(alpha) => pdfcraft_edit::ImageChange::Opacity(*alpha),
    };
    let page_model = pdfcraft_model::pages(doc)
        .into_iter()
        .nth(page)
        .ok_or_else(|| EditError::Edit(pdfcraft_edit::EditError::Invalid(format!("page {} not found", page + 1))))?;
    let target_stream_obj = match page_model.dict.get(b"Contents") {
        None => None,
        Some(c) => match &*doc.resolve(c) {
            pdfcraft_cos::Object::Array(a) => a.get(img.stream).and_then(|o| o.as_ref()),
            _ if img.stream == 0 => c.as_ref(),
            _ => None,
        },
    };

    let added_items: Vec<(usize, pdfcraft_edit::Added)> = pdfcraft_edit::list_added(doc).into_iter().filter(|a| a.page == page).enumerate().collect();
    // Ownership belongs to the drawing stream, not the XObject: original and added images may
    // show the same resource without sharing an editable item.
    let shows_image = |a: &pdfcraft_edit::Added| img.object.is_some_and(|t| matches!(&a.content, AddedContent::Image(ai) if ai.image == t));
    let matched_added = added_items.iter().find(|(_, a)| target_stream_obj == Some(a.obj) && (img.object.is_none() || shows_image(a)));

    let mut ai_to_update = None;
    if let Some((added_idx, added_item)) = matched_added
        && let AddedContent::Image(ai) = added_item.content.clone()
    {
        // Page visibility alone is not a crop: dragging an added image over the page edge
        // must not discard its editable added-item identity on the next resize.
        let has_active_crop = ai.crop.iter().any(|v| v.abs() > 1e-6)
            || img.frame_rect().is_none_or(|frame| frame.iter().zip(img.rect).any(|(a, b)| (a - b).abs() > 1e-4));
        let non_axis_transform = matches!(change, ImageEdit::Transform([a, b, c, d, _, _])
            if !((b.abs() < 1e-5 && c.abs() < 1e-5) || (a.abs() < 1e-5 && d.abs() < 1e-5)));
        let should_promote = has_active_crop
            || non_axis_transform
            || matches!(
                change,
                ImageEdit::Crop(_)
                    | ImageEdit::RemoveCrop
                    | ImageEdit::RotateBy(_)
                    | ImageEdit::Arrange(_)
                    | ImageEdit::Delete
                    | ImageEdit::Opacity(_)
            );

        if should_promote {
            doc.update_dict(added_item.obj, |d| {
                d.remove(b"PCAdded");
                d.remove(b"PCMark");
            })
            .map_err(|e| EditError::Edit(pdfcraft_edit::EditError::Invalid(e.to_string())))?;
        } else {
            ai_to_update = Some((*added_idx, ai));
        }
    }

    if let Some((added_idx, mut ai)) = ai_to_update {
        let view = Matrix(page_model.view_matrix(doc));
        let to_display = view.invert().ok_or_else(|| EditError::Edit(pdfcraft_edit::EditError::Invalid("invalid page transform".into())))?;

        match change {
            ImageEdit::Move(to) => {
                ai.rect = to_display.bbox(*to);
                pdfcraft_edit::update_content(doc, page, added_idx, &AddedContent::Image(ai))?;
            }
            ImageEdit::Transform(_) | ImageEdit::Flip { .. } => {
                let pdfcraft_edit::ImageChange::Transform(t) = c else {
                    return Err(EditError::Edit(pdfcraft_edit::EditError::Invalid("expected transform".into())));
                };
                let t_display = view.then(&Matrix(t)).then(&to_display);
                let [ta, tb, tc, td, _, _] = t_display.0;
                let is_parallel = tb.abs() < 1e-5 && tc.abs() < 1e-5;
                let is_perpendicular = ta.abs() < 1e-5 && td.abs() < 1e-5;

                let (quarters_ccw, disp_flip_h, disp_flip_v) = if is_parallel {
                    (0, ta < 0.0, td < 0.0)
                } else if is_perpendicular {
                    match (tb > 0.0, tc > 0.0) {
                        (true, false) => (1, false, false),
                        (false, true) => (3, false, false),
                        (true, true) => (1, false, true),
                        (false, false) => (1, true, false),
                    }
                } else {
                    return Err(EditError::Edit(pdfcraft_edit::EditError::Invalid(
                        "non-axis-aligned transforms are not supported for added images".into(),
                    )));
                };
                let (toggle_h, toggle_v) = if ai.rotation % 2 == 1 { (disp_flip_v, disp_flip_h) } else { (disp_flip_h, disp_flip_v) };
                ai.flip_h ^= toggle_h;
                ai.flip_v ^= toggle_v;
                ai.rotation = (ai.rotation + quarters_ccw) % 4;
                ai.rect = t_display.bbox(ai.rect);
                pdfcraft_edit::update_content(doc, page, added_idx, &AddedContent::Image(ai))?;
            }
            ImageEdit::Rotate(q) => {
                let k = ((4 - q.rem_euclid(4)) % 4) as u8;
                ai.rotation = (ai.rotation + k) % 4;
                let r = ai.rect;
                let (cx, cy) = ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
                if k % 2 == 1 {
                    let (w, h) = (r[2] - r[0], r[3] - r[1]);
                    ai.rect = [cx - h / 2.0, cy - w / 2.0, cx + h / 2.0, cy + w / 2.0];
                }
                pdfcraft_edit::update_content(doc, page, added_idx, &AddedContent::Image(ai))?;
            }
            ImageEdit::Replace { .. } => {
                let pdfcraft_edit::ImageChange::Replace(new_image) = c else {
                    return Err(EditError::Edit(pdfcraft_edit::EditError::Invalid("expected replace".into())));
                };
                ai.image = new_image;
                pdfcraft_edit::update_content(doc, page, added_idx, &AddedContent::Image(ai))?;
            }
            ImageEdit::Crop(_)
            | ImageEdit::RemoveCrop
            | ImageEdit::RotateBy(_)
            | ImageEdit::Arrange(_)
            | ImageEdit::Delete
            | ImageEdit::Ungroup
            | ImageEdit::Opacity(_) => {
                pdfcraft_edit::change_image(doc, page, index, &c)?;
            }
        }
    } else {
        pdfcraft_edit::change_image(doc, page, index, &c)?;
    }
    Ok(())
}

/// Forget cached calculation order and field metadata after changing the form structure.
fn invalidate_form_script_snapshot(cx: &mut EditCtx) {
    if let Some(js) = cx.js.as_mut() {
        js.invalidate_calculations();
        js.invalidate_field_snapshots();
    }
}

/// Unembed fonts; an error when a name matches no font or nothing can be unembedded. The programs
/// go only on a full rewrite, so the document asks for one.
fn unembed_fonts(
    doc: &mut pdfcraft_cos::Document,
    fonts: &Option<Vec<String>>,
    keep_subset_tag: bool,
) -> Result<pdfcraft_optimize::unembed::Plan, EditError> {
    let request = pdfcraft_optimize::unembed::Request { fonts: fonts.clone(), keep_subset_tag };
    // One pass plans and edits; the caller discards the copy when this refuses.
    let done = pdfcraft_optimize::unembed::unembed(doc, &request).map_err(|e| EditError::Invalid(e.to_string()))?;
    if !done.unmatched.is_empty() {
        return Err(EditError::Invalid(format!("no font is named {}", done.unmatched.join(", "))));
    }
    if done.unembedded() == 0 {
        return Err(EditError::Invalid("no font can be unembedded".into()));
    }
    doc.require_full_save();
    Ok(done)
}

fn clear_reset_skipped_for_names(
    doc: &pdfcraft_cos::Document,
    names: Option<&[String]>,
    skipped: &mut std::collections::HashSet<pdfcraft_cos::ObjRef>,
) {
    if skipped.is_empty() {
        return;
    }
    if let Some(target_names) = names {
        let target_set: std::collections::HashSet<&str> = target_names.iter().map(String::as_str).collect();
        for f in pdfcraft_forms::fields(doc) {
            if target_set.contains(f.name.as_str()) {
                skipped.remove(&f.obj);
            }
        }
    } else {
        skipped.clear();
    }
}

fn clear_reset_skipped_for_changes(
    doc: &pdfcraft_cos::Document,
    changes: &[pdfcraft_forms::FieldChange],
    skipped: &mut std::collections::HashSet<pdfcraft_cos::ObjRef>,
) {
    if skipped.is_empty() {
        return;
    }
    let mut names_to_clear: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for c in changes.iter().filter(|c| c.value.is_some()) {
        if let Some(obj) = c.object {
            skipped.remove(&obj);
        } else {
            names_to_clear.insert(c.name.as_str());
        }
    }
    if !names_to_clear.is_empty() {
        for f in pdfcraft_forms::fields(doc) {
            if names_to_clear.contains(f.name.as_str()) {
                skipped.remove(&f.obj);
            }
        }
    }
}

/// Reset form widgets and, for a laid-out XFA form, any non-widget drawn or embedded fields
/// back to their template defaults.
fn reset_form(doc: &mut pdfcraft_cos::Document, names: Option<&[String]>, cx: &mut EditCtx) -> Result<(), EditError> {
    let xfa_laid_out = pdfcraft_xfa::existing_layout(doc).is_some();
    let parsed_tpl;
    let mut resolved_written: Vec<crate::xfa_form::WrittenField> = Vec::new();
    let (widget_names, targeted_widgets, unshown_names, tpl) = if xfa_laid_out && let Some(requested) = names {
        let fields: std::collections::HashSet<String> = pdfcraft_forms::fields(doc).into_iter().map(|f| f.name).collect();
        let mut widgets = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut other = Vec::new();
        let mut selectors = Vec::new();
        for name in requested {
            if fields.contains(name) {
                if seen.insert(name.clone()) {
                    widgets.push(name.clone());
                }
                resolved_written.push((name.clone(), None));
                continue;
            }
            selectors.push(name.clone());
            let mut matched_widget = false;
            for (expanded, obj) in xfa::matching_widget_objects(doc, std::slice::from_ref(name)) {
                if fields.contains(&expanded) {
                    matched_widget = true;
                    if seen.insert(expanded.clone()) {
                        widgets.push(expanded.clone());
                    }
                    resolved_written.push((expanded, Some(obj)));
                }
            }
            if !matched_widget {
                other.push(name.clone());
            }
        }
        let tpl = if !other.is_empty() {
            let tpl = match cx.xfa.as_deref() {
                Some(t) => t,
                None => {
                    parsed_tpl = pdfcraft_xfa::template_of(doc).map_err(|e| EditError::Write(e.to_string()))?;
                    &parsed_tpl
                }
            };
            if let Some(missing) = xfa::missing_unshown_field(doc, tpl, &other) {
                return Err(pdfcraft_forms::FormError::NoSuchField(missing).into());
            }
            Some(tpl)
        } else {
            cx.xfa.as_deref()
        };
        (Some(widgets), Some(seen), Some(selectors), tpl)
    } else {
        (None, None, None, cx.xfa.as_deref())
    };
    let skip_widgets = widget_names.as_ref().is_some_and(Vec::is_empty);
    if !skip_widgets {
        let target = widget_names.as_deref().or(names);
        let res = if let Some(js) = cx.js.as_mut() {
            pdfcraft_forms::reset_with_formatting(doc, target, js, !cx.defer_reset_callbacks).map(|_| ())
        } else {
            pdfcraft_forms::reset(doc, target).map(|_| ())
        };
        match res {
            Ok(()) => {}
            // A laid-out XFA form whose fields are all drawn (no widgets) still clears its
            // XFA data on a whole-form reset.
            Err(pdfcraft_forms::FormError::NoForm) if names.is_none() && xfa_laid_out => {}
            Err(e) => return Err(e.into()),
        }
        clear_reset_skipped_for_names(doc, target, &mut cx.xfa_reset_skipped);
    }
    if xfa_laid_out {
        let unshown_target = unshown_names.as_deref().or(names);
        let unshown = xfa::reset_unshown(
            doc,
            tpl,
            unshown_target,
            targeted_widgets.as_ref(),
            &mut cx.xfa_datasets,
            &mut cx.xfa_out.console,
            &mut cx.xfa_out.errors,
        )
        .map_err(EditError::Write)?;
        cx.xfa_needs_relayout |= unshown.needs_relayout;
        if !cx.xfa_reset_skipped.is_empty() {
            for (_, obj) in &unshown.written {
                if let Some(obj) = obj {
                    cx.xfa_reset_skipped.remove(obj);
                }
            }
        }
        resolved_written.extend(unshown.written);
        cx.xfa_reset_skipped.extend(unshown.skipped);
        if names.is_some() {
            cx.xfa_reset_written.push_back(resolved_written);
        }
    }
    Ok(())
}

/// Perform an edit on a working copy (the caller discards it on error).
pub(crate) fn run_edit(doc: &mut pdfcraft_cos::Document, edit: &Edit, cx: &mut EditCtx) -> Result<(), EditError> {
    match edit {
        Edit::RotatePages { pages, degrees } => pdfcraft_organize::rotate_pages(doc, pages, *degrees)?,
        Edit::DeletePages { pages } => pdfcraft_organize::delete_pages(doc, pages)?,
        Edit::MovePages { pages, to } => pdfcraft_organize::move_pages(doc, pages, *to)?,
        Edit::ReversePages { pages } => pdfcraft_organize::reverse_pages(doc, pages)?,
        Edit::InsertBlankPage { at, width, height } => {
            pdfcraft_organize::insert_blank_page(doc, *at, *width, *height)?;
        }
        Edit::SetInfo { key, value } => pdfcraft_organize::set_info(doc, key, value)?,
        Edit::DuplicatePages { pages, at } => {
            // A copy of a page cannot be tied back to the marks an earlier redaction of this edit
            // applied: text put back under a mark would sit on the copy, unchecked. Fail closed.
            if !cx.redaction_marks.is_empty() {
                return Err(EditError::Invalid(
                    "a batch that applies redactions can't also copy pages: the copies can't be checked against the marks; the document was not changed"
                        .into(),
                ));
            }
            pdfcraft_organize::duplicate_pages(doc, pages, *at)?
        }
        Edit::SpawnTemplate { name, at, rename } => {
            pdfcraft_organize::spawn_template(doc, name, *at, *rename)?;
        }
        Edit::SetTemplateHidden { name, hidden } => pdfcraft_organize::set_template_hidden(doc, name, *hidden)?,
        Edit::ReplacePages { pages, name, bytes, src_pages } => {
            let src = crate::sources::open_source_into(name, bytes, doc)?;
            pdfcraft_organize::replace_pages(doc, pages, &src, src_pages)?;
        }
        Edit::SetPageBox { pages, which, spec } => pdfcraft_organize::set_page_box(doc, pages, *which, *spec)?,
        Edit::ScalePages { pages, request } => {
            // The marks an earlier redaction of this edit applied are in the page's old geometry;
            // checked against the scaled page, they would miss what is under them. Fail closed.
            if !cx.redaction_marks.is_empty() {
                return Err(EditError::Invalid(
                    "a batch that applies redactions can't also scale pages: the scaled pages can't be checked against the marks; the document was not changed"
                        .into(),
                ));
            }
            scale_pages(doc, pages, request.clone())?
        }
        Edit::SetTransition { pages, spec } => pdfcraft_organize::set_transition(doc, pages, spec)?,
        Edit::InsertPagesFrom { name, bytes, pages, at, field_conflicts } => {
            let src = crate::sources::open_source_into(name, bytes, doc)?;
            let pages = match pages {
                Some(p) => p.clone(),
                None => (0..pdfcraft_organize::page_count(&src)?).collect(),
            };
            // The file's bookmarks come along under one named after it, as in Combine Files.
            let title = std::path::Path::new(name).file_stem().map_or_else(|| name.clone(), |s| s.to_string_lossy().into_owned());
            let outcome = pdfcraft_organize::insert_file_pages(doc, &src, &title, &pages, *at, *field_conflicts)?;
            cx.renamed_fields = outcome.renamed_fields;
            invalidate_form_script_snapshot(cx);
        }
        Edit::AddBookmark { parent, index, title, page, left, top } => {
            pdfcraft_organize::add_bookmark_at(doc, parent, *index, title, *page, *left, *top)?;
        }
        Edit::RenameBookmark { path, title } => pdfcraft_organize::rename_bookmark(doc, path, title)?,
        Edit::DeleteBookmark { path } => pdfcraft_organize::delete_bookmark(doc, path)?,
        Edit::MoveBookmark { from, to_parent, index } => {
            pdfcraft_organize::move_bookmark(doc, from, to_parent, *index)?;
        }
        Edit::SetBookmarkPage { path, page } => pdfcraft_organize::set_bookmark_page(doc, path, *page)?,
        Edit::SetBookmarkColor { path, color } => pdfcraft_organize::set_bookmark_color(doc, path, *color)?,
        Edit::SetBookmarkStyle { path, bold, italic } => pdfcraft_organize::set_bookmark_style(doc, path, *bold, *italic)?,
        Edit::ImportBookmarks { parent, index, bookmarks, replace } => {
            pdfcraft_organize::import_outline(doc, parent, *index, bookmarks, *replace)?;
        }
        Edit::BookmarksFromStructure => {
            pdfcraft_organize::add_bookmark_tree(doc, "Untitled", &crate::suggest_outline::structure_entries(doc).0)?;
        }
        Edit::BookmarksFromTextStyles { levels } => {
            if levels.is_empty() {
                return Err(EditError::Invalid("choose a text style for at least one bookmark level".into()));
            }
            // Each line goes to the first level whose style it is in: a style given again, or one
            // within the size tolerance of an earlier level's, would leave its level empty.
            for (i, a) in levels.iter().enumerate() {
                if let Some(j) = levels.iter().skip(i.saturating_add(1)).position(|b| a.matches(b)) {
                    let (first, second) = (i.saturating_add(1), i.saturating_add(j).saturating_add(2));
                    return Err(EditError::Invalid(format!(
                        "bookmark levels {first} and {second} have the same text style: choose a different one for each level"
                    )));
                }
            }
            let entries = crate::text_style_bookmarks::headings(doc, levels);
            if entries.is_empty() {
                return Err(EditError::Invalid("no text is set in the chosen styles".into()));
            }
            pdfcraft_organize::add_bookmark_tree(doc, "Untitled", &entries)?;
        }
        Edit::NumberPages { from, to, style, prefix, first } => pdfcraft_organize::number_pages(doc, *from, *to, *style, prefix, *first)?,
        Edit::AddMeasurement(m) => {
            measure::add(doc, m, &cx.meta())?;
        }
        Edit::SetMeasurementScale { page, bbox, name, scale } => measure::set_scale(doc, *page, *bbox, name, scale)?,
        Edit::MeasurementGroup(g) => {
            measure::groups::apply(doc, g, &cx.meta())?;
        }
        Edit::AddAnnotation(a) => {
            pdfcraft_annot::add_annotation(doc, a, &cx.meta())?;
        }
        Edit::PasteComments { xfdf, page, offset } => {
            // Names from the edit's own id generator: unique to this paste within the document.
            let prefix = cx.meta().id;
            let report = pdfcraft_xfdf::import_comments(doc, xfdf, Some(*page), Some(&prefix), *offset)?;
            if report.comments == 0 {
                return Err(EditError::Invalid("the clipboard holds no comments".into()));
            }
            note_skipped(doc, &report);
            note_actions_dropped(doc, &report);
        }
        Edit::AddCustomStamp { page, rect, name, file, author, line } => {
            let src = mark_source(doc, file)?;
            let line = line.as_deref().map(str::trim).filter(|l| !l.is_empty()).map(|l| l.chars().take(crate::MAX_STAMP_LINE).collect::<String>());
            let picture = (src.size.0.max(1.0), src.size.1.max(1.0));
            // A text line adds its band under the picture, and widens the stamp to fit (#1741).
            let (sw, sh) = pdfcraft_annot::custom_stamp_size(picture, line.as_deref());
            let natural = rect[2] == rect[0] && rect[3] == rect[1];
            let rotation = pdfcraft_organize::page_rotation(doc, *page)?;
            // The picture as displayed: a quarter turn swaps its sides in user space.
            let (dw, dh) = if matches!(rotation, 90 | 270) { (sh, sw) } else { (sw, sh) };
            let rect = if natural {
                let k = (200.0 / sw.max(sh)).min(1.0);
                let (w, h) = (dw * k, dh * k);
                [rect[0] - w / 2.0, rect[1] - h / 2.0, rect[0] + w / 2.0, rect[1] + h / 2.0]
            } else {
                fit_picture(*rect, dw, dh)
            };
            let shape = Shape::CustomStamp { rect, name: name.clone(), picture: src.xobject, image: src.image, size: picture, line };
            let style = pdfcraft_annot::Style::default_for(&shape);
            let new = NewAnnotation { page: *page, shape, style, contents: name.clone(), author: author.clone() };
            let index = pdfcraft_annot::add_annotation(doc, &new, &cx.meta())?;
            pdfcraft_annot::orient_image_stamp(doc, *page, index, rotation)?;
        }
        Edit::AddModel3d { page, rect, model, poster, activation, name } => {
            // A file that is not a model is refused before its poster is brought in.
            pdfcraft_annot::check_model(model)?;
            let poster = match poster {
                Some(file) => Some(model_poster(doc, *rect, file)?),
                None => None,
            };
            let new = pdfcraft_annot::NewModel3d { page: *page, rect: *rect, model, activation: *activation, poster, contents: name };
            pdfcraft_annot::add_3d_model(doc, &new, &cx.meta())?;
        }
        Edit::DeleteAnnotation { page, index } => pdfcraft_annot::delete_annotation(doc, *page, *index)?,
        Edit::SetAnnotationContents { page, index, text } => pdfcraft_annot::set_contents(doc, *page, *index, text, &cx.meta())?,
        Edit::ReplyToAnnotation { page, index, text, author } => {
            pdfcraft_annot::add_reply(doc, *page, *index, text, author, &cx.meta())?;
        }
        Edit::SetAnnotationStatus { page, index, state, author } => {
            pdfcraft_annot::set_review_state(doc, *page, *index, *state, author, &cx.meta())?;
        }
        Edit::EraseInk { page, index, path, radius } => {
            pdfcraft_annot::erase_ink(doc, *page, *index, path, *radius, &cx.meta())?;
        }
        Edit::FixHairlines { pages, settings } => {
            let fixed = pdfcraft_edit::fix_hairlines(doc, pages, settings)?;
            if fixed.lines == 0 {
                return Err(EditError::Edit(pdfcraft_edit::EditError::Invalid("no hairlines found on those pages".into())));
            }
        }
        Edit::RenameInk { from, to } => {
            let done = pdfcraft_edit::rename_ink(doc, from, to)?;
            if !done.complete {
                return Err(EditError::Edit(pdfcraft_edit::EditError::Invalid(format!(
                    "the rename stopped at a limit or an object it couldn't read, so a colour space may still name the ink {from}; the document was not changed"
                ))));
            }
            if done.spaces == 0 {
                return Err(EditError::Edit(pdfcraft_edit::EditError::Invalid(format!("no colour space names the ink {from}"))));
            }
        }
        Edit::AddAttachment { name, bytes, description, mime } => {
            pdfcraft_organize::add_attachment(doc, name, bytes, description.as_deref(), mime.as_deref(), cx.date.as_deref())?;
        }
        Edit::DeleteAttachment { key } => pdfcraft_organize::delete_attachment(doc, key)?,
        Edit::ConvertColours { pages, settings } => {
            let mut recolour = |doc: &pdfcraft_cos::Document, s: &pdfcraft_cos::Stream, t: pdfcraft_edit::ColourTarget| {
                let target = match t {
                    pdfcraft_edit::ColourTarget::Gray => pdfcraft_optimize::ImageTarget::Gray,
                    pdfcraft_edit::ColourTarget::Rgb => pdfcraft_optimize::ImageTarget::Rgb,
                    pdfcraft_edit::ColourTarget::Cmyk => pdfcraft_optimize::ImageTarget::Cmyk,
                };
                pdfcraft_optimize::recolour_image(doc, s, target)
            };
            let done = pdfcraft_edit::convert_colours(doc, pages, settings, &mut recolour)?;
            if done.colours == 0 && done.images == 0 {
                return Err(EditError::Edit(pdfcraft_edit::EditError::Invalid("nothing on those pages needed converting".into())));
            }
        }
        Edit::ConvertSpotsToProcess { inks } => {
            let done = pdfcraft_edit::convert_spots_to_process(doc, inks)?;
            if done.converted() == 0 {
                let why = done.refused.first().map_or_else(
                    || "no spot ink to convert was found".to_owned(),
                    |r| {
                        if r.ink.is_empty() {
                            format!("nothing was converted: {}", r.reason)
                        } else {
                            format!("nothing was converted: {} ({})", r.reason, r.ink)
                        }
                    },
                );
                return Err(EditError::Edit(pdfcraft_edit::EditError::Invalid(why)));
            }
        }
        Edit::EditAttachmentDescription { key, description } => {
            pdfcraft_organize::set_attachment_description(doc, key, description.as_deref())?;
        }
        Edit::ReplaceText { page, quads, text, author, strike, caret } => {
            // One `/NM` each: the strikeout is grouped with the caret, and XFDF names that link by
            // the caret's `/NM` (#2666).
            let (strike_meta, caret_meta) = (cx.meta(), cx.meta());
            pdfcraft_annot::add_text_replacement(
                doc,
                pdfcraft_annot::TextReplacement {
                    page: *page,
                    quads,
                    replacement: text,
                    author,
                    strike,
                    caret,
                    strike_meta: &strike_meta,
                    caret_meta: &caret_meta,
                },
            )?;
        }
        Edit::MarkAnnotation { page, index, marked, author } => {
            pdfcraft_annot::set_marked(doc, *page, *index, *marked, author, &cx.meta())?;
        }
        Edit::LockAnnotation { page, index, locked } => pdfcraft_annot::set_locked(doc, *page, *index, *locked)?,
        Edit::MoveAnnotation { page, index, dx, dy } => pdfcraft_annot::move_annotation(doc, *page, *index, *dx, *dy, &cx.meta())?,
        Edit::ReshapeAnnotation { page, index, points } => pdfcraft_annot::set_points(doc, *page, *index, points, &cx.meta())?,
        Edit::SetAnnotationPopup { page, index, rect, open } => pdfcraft_annot::set_popup(doc, *page, *index, *rect, *open, &cx.meta())?,
        Edit::SetMarkupRange { page, index, quads } => pdfcraft_annot::set_quads(doc, *page, *index, quads, &cx.meta())?,
        Edit::ResizeAnnotation { page, index, rect } => pdfcraft_annot::set_rect(doc, *page, *index, *rect, &cx.meta())?,
        Edit::StyleAnnotation { page, index, color, opacity, width, endings } => {
            pdfcraft_annot::set_style(
                doc,
                *page,
                *index,
                pdfcraft_annot::StyleChange { color: *color, opacity: *opacity, width: *width, endings: endings.clone() },
                &cx.meta(),
            )?;
        }
        Edit::FillAnnotation { page, index, fill } => pdfcraft_annot::set_fill(doc, *page, *index, *fill, &cx.meta())?,
        Edit::PartOpacity { page, index, fill, text } => pdfcraft_annot::set_part_opacity(doc, *page, *index, *fill, *text, &cx.meta())?,
        Edit::FontSizeAnnotation { page, index, size } => pdfcraft_annot::set_font_size(doc, *page, *index, *size, &cx.meta())?,
        Edit::BorderColorAnnotation { page, index, color } => pdfcraft_annot::set_border_color(doc, *page, *index, *color, &cx.meta())?,
        Edit::BorderShapeAnnotation { page, index, shape } => pdfcraft_annot::set_border_shape(doc, *page, *index, *shape, &cx.meta())?,
        Edit::SetAnnotationInfo { page, index, author, subject, icon } => {
            pdfcraft_annot::set_info(doc, *page, *index, author.as_deref(), subject.as_deref(), *icon, &cx.meta())?;
        }
        Edit::SetFieldValue { name, value } => {
            let mut set = |doc: &mut pdfcraft_cos::Document, value: &FieldValue| match cx.js.as_mut() {
                Some(js) => pdfcraft_forms::set_value_with(doc, name, value, js),
                None => pdfcraft_forms::set_value(doc, name, value),
            };
            // A date typed by another of an XFA date field's patterns is kept in the first, before
            // the field's format reads it more loosely (`18OCT16` in a `YYYYMMDD|DDMMMYY` field is
            // the 18th of October 2016, not a day of 2018).
            let laid_out = pdfcraft_xfa::xfa_shape(doc).is_some_and(|s| s.laid_out);
            let typed = if laid_out { xfa::typed_date(doc, cx.xfa.as_deref(), name, value) } else { None };
            set(doc, typed.as_ref().unwrap_or(value))?;
            clear_reset_skipped_for_names(doc, Some(std::slice::from_ref(name)), &mut cx.xfa_reset_skipped);
        }
        Edit::ApplyScriptChanges { changes } => {
            match cx.js.as_mut() {
                Some(js) => {
                    js.invalidate_field_snapshots();
                    pdfcraft_forms::apply_script_changes(doc, changes, js)?;
                }
                None => pdfcraft_forms::apply_script_changes(doc, changes, &mut pdfcraft_forms::NoScripts)?,
            }
            clear_reset_skipped_for_changes(doc, changes, &mut cx.xfa_reset_skipped);
        }
        Edit::XfaEvent { som, activity } => {
            let tpl = cx.xfa.clone().ok_or_else(|| EditError::Invalid("this is not a laid-out XFA form, or JavaScript is off".into()))?;
            let highlight = cx.highlight();
            let mut run = xfa::XfaRun {
                page_count: cx.pages,
                out: &mut cx.xfa_out,
                datasets: cx.xfa_datasets,
                ran_away: false,
                highlight,
                time_scale: cx.xfa_time_scale,
                answers: std::mem::take(&mut cx.xfa_answers),
                relaid: false,
                instances_removed: &mut cx.xfa_instances_removed,
            };
            let ran = if matches!(activity.as_str(), "enter" | "exit") {
                xfa::on_focus(doc, &tpl, som, activity, &mut run).map(|changes| changes.is_empty())
            } else {
                xfa::on_event(doc, &tpl, som, activity, &mut run).map(|()| false)
            };
            cx.xfa_datasets = run.datasets;
            cx.xfa_ran_away |= run.ran_away;
            // The next XFA run of a batch starts from the page count this one left.
            cx.pages = run.page_count;
            cx.xfa_relaid |= run.relaid;
            if run.relaid {
                cx.xfa_needs_relayout = false;
                cx.xfa_reset_skipped.clear();
            }
            // The next edit of a batch reads the highlight this one's scripts set.
            let on = run.highlight;
            cx.set_highlight(on);
            // A form laid out again changed, whatever its scripts counted.
            cx.xfa_unchanged = ran.map_err(EditError::Invalid)? && !cx.xfa_relaid;
        }
        Edit::SetFieldImage { name, image } | Edit::SetFieldImageTarget { name, image, .. } => {
            let object = match edit {
                Edit::SetFieldImageTarget { object, .. } => Some(*object),
                _ => None,
            };
            if object.is_some_and(|object| !pdfcraft_forms::fields(doc).iter().any(|f| f.name == *name && f.obj == object)) {
                return Err(EditError::Invalid("the selected image field is no longer available".into()));
            }
            // As filling a value does: a read-only field keeps its picture.
            let read_only = |f: &pdfcraft_forms::Field| f.name == *name && f.read_only() && object.is_none_or(|object| f.obj == object);
            if pdfcraft_forms::fields(doc).iter().any(read_only) {
                return Err(pdfcraft_forms::FormError::ReadOnly(name.clone()).into());
            }
            let (img, _) = embed_image(doc, name, image)?;
            let px = match &*doc.get(img) {
                pdfcraft_cos::Object::Stream(s) => (s.dict.int(b"Width").unwrap_or(1) as u32, s.dict.int(b"Height").unwrap_or(1) as u32),
                _ => (1, 1),
            };
            // An XFA image field keeps the picture in the data too (as Designer saves it), and a
            // laid-out form shows it from there: so only pictures the layout can show, and only
            // for image fields (a laid-out one carries its SOM path; a static form's field name
            // is its path).
            let is_xfa = pdfcraft_xfa::read_packets(doc).ok().flatten().is_some();
            let image_field = is_xfa
                && pdfcraft_forms::fields(doc).iter().any(|f| f.name == *name && f.button == Some(pdfcraft_forms::af::ButtonAction::ImportIcon));
            if image_field {
                let Some(content_type) = image_content_type(image) else {
                    return Err(EditError::Invalid(format!("{name}: an XFA form keeps a PNG, JPEG, GIF, BMP or TIFF picture; choose one of those")));
                };
                pdfcraft_forms::set_button_icon_target(doc, name, object, img, px)?;
                let som = pdfcraft_xfa::fields_by_som(doc).into_iter().find(|(_, n)| n == name).map(|(s, _)| s).unwrap_or_else(|| name.clone());
                let path = match cx.xfa.as_deref() {
                    Some(tpl) => pdfcraft_xfa::data_path(tpl, &som),
                    None => pdfcraft_xfa::som_to_path(&som),
                };
                let r =
                    pdfcraft_xfa::write_data_image(doc, &path, content_type, image, cx.xfa_datasets).map_err(|e| EditError::Write(e.to_string()))?;
                if !r.written && r.warnings.is_empty() {
                    return Err(EditError::Write(format!("{name}: the picture could not be written into the form's data")));
                }
                cx.xfa_datasets = r.stream.or(cx.xfa_datasets);
                cx.xfa_out.errors.extend(r.warnings);
                xfa_after_data_change(doc, cx, false)?;
            } else {
                pdfcraft_forms::set_button_icon_target(doc, name, object, img, px)?;
            }
        }
        Edit::ResetForm { names } => reset_form(doc, names.as_deref(), cx)?,
        Edit::AddField { page, rect, kind, name } => {
            pdfcraft_forms::add_field(doc, *page, *rect, kind, name.as_deref())?;
            invalidate_form_script_snapshot(cx);
        }
        Edit::SetFieldProps { name, props } => {
            pdfcraft_forms::set_props(doc, name, props)?;
            invalidate_form_script_snapshot(cx);
        }
        Edit::DuplicateField { name, pages } => {
            if pdfcraft_forms::duplicate_field(doc, name, pages)? == 0 {
                return Err(EditError::Form(pdfcraft_forms::FormError::Invalid(format!("{name} is already on those pages"))));
            }
            invalidate_form_script_snapshot(cx);
        }
        Edit::PasteField { name, widgets, page, offset } => {
            pdfcraft_forms::paste_field(doc, name, widgets, *page, *offset)?;
        }
        Edit::DeleteField { name } => {
            pdfcraft_forms::delete_field(doc, name)?;
            invalidate_form_script_snapshot(cx);
        }
        Edit::DeleteWidget { name, widget } => {
            pdfcraft_forms::delete_widget(doc, name, *widget)?;
            invalidate_form_script_snapshot(cx);
        }
        Edit::CopyField { source, widget, page, rect, name } => {
            pdfcraft_forms::copy_field(doc, source, *widget, *page, *rect, name)?;
            invalidate_form_script_snapshot(cx);
        }
        Edit::SetTabOrder { pages, order } => pdfcraft_forms::set_tab_order(doc, pages, *order)?,
        Edit::MoveInTabOrder { name, earlier } => pdfcraft_forms::move_in_tab_order(doc, name, *earlier)?,
        // As after a script edit: the values the new order gives show at once.
        Edit::SetCalculationOrder { names } => {
            pdfcraft_forms::set_calculation_order(doc, names)?;
            if let Some(js) = cx.js.as_mut() {
                js.invalidate_calculations();
            }
            match cx.js.as_mut() {
                Some(js) => pdfcraft_forms::recalculate_with(doc, js)?,
                None => pdfcraft_forms::recalculate(doc)?,
            };
        }
        Edit::SetInitialView(v) => pdfcraft_organize::set_initial_view(doc, v)?,
        Edit::AutoTagText => {
            a11y::autotag_text(doc).map_err(|e| EditError::Accessibility(e.to_string()))?;
        }
        Edit::SetAltText { figure, alt } => {
            let r = pdfcraft_cos::ObjRef::new(*figure, doc.generation(*figure));
            a11y::set_alt(doc, r, alt.as_deref()).map_err(|e| EditError::Accessibility(e.to_string()))?;
        }
        Edit::AutoTagFormFields => {
            a11y::tag_form_fields(doc).map_err(EditError::Accessibility)?;
        }
        Edit::SetTagProperty { object, property, value } => {
            a11y::set_tag_property(doc, *object, *property, value.as_deref()).map_err(|e| EditError::Accessibility(e.to_string()))?;
        }
        Edit::MoveTag { object, anchor, placement } => {
            a11y::move_tag(doc, *object, *anchor, *placement).map_err(|e| EditError::Accessibility(e.to_string()))?;
        }
        Edit::EditTextLine { page, line, text } => {
            pdfcraft_edit::replace_line(doc, *page, *line, text)?;
        }
        Edit::SetFieldScript { name, event, script } => {
            pdfcraft_forms::set_field_script(doc, name, event, script.as_deref())?;
            if let Some(js) = cx.js.as_mut() {
                js.invalidate_calculations();
            }
            match cx.js.as_mut() {
                Some(js) => pdfcraft_forms::recalculate_with(doc, js)?,
                None => pdfcraft_forms::recalculate(doc)?,
            };
        }
        Edit::ConvertPdfA { level } => {
            pdfcraft_preflight::convert(doc, *level).map_err(|e| EditError::Invalid(e.to_string()))?;
        }
        Edit::RemoveStandardId { standard } => pdfcraft_organize::remove_standard_id(doc, *standard)?,
        Edit::UnembedFonts { fonts, keep_subset_tag } => cx.unembedded = Some(unembed_fonts(doc, fonts, *keep_subset_tag)?),
        Edit::SetDocumentScript { name, script } => pdfcraft_forms::set_document_script(doc, name, script.as_deref())?,
        Edit::AddOcrText { page, words } => {
            crate::ocr::layer::add_text(doc, *page, words)?;
        }
        Edit::EnhanceScan { images } => crate::scan_clean::write_back(doc, images)?,
        Edit::EditPageImage { page, index, change } => run_edit_page_image(doc, *page, *index, change)?,
        Edit::MoveObjects { page, objects, offset } => pdfcraft_edit::move_objects(doc, *page, objects, *offset)?,
        Edit::DeleteObjects { page, objects } => crate::object_clip::delete(doc, *page, objects, |doc, edit| run_edit(doc, edit, cx))?,
        Edit::PasteObjects { page, clip, offset } => crate::object_clip::paste(doc, *page, clip, *offset)?,
        Edit::EditTextBlock { page, block, text, style } => {
            pdfcraft_edit::rewrite_block(doc, *page, *block, Some(text), style)?;
        }
        Edit::PrepareText { page } => {
            let result = pdfcraft_edit::text::forms::prepare(doc, *page)?;
            if result.expanded == 0 && result.repaired_fonts == 0 {
                return Err(EditError::Invalid(
                    result.refused.first().cloned().unwrap_or_else(|| "this page has no supported grouped text to prepare".into()),
                ));
            }
            cx.prepared = Some(result);
        }
        Edit::RegisterTextFont { page, bytes } => {
            pdfcraft_edit::text::register_text_font(doc, *page, bytes)?;
        }
        Edit::MarkDecorative { figure } => {
            let r = pdfcraft_cos::ObjRef::new(*figure, doc.generation(*figure));
            a11y::mark_decorative(doc, r).map_err(|e| EditError::Accessibility(e.to_string()))?;
        }
        Edit::MarkTagArtifact { object } => {
            a11y::mark_tag_artifact(doc, *object).map_err(|e| EditError::Accessibility(e.to_string()))?;
        }
        Edit::MarkUntaggedArtifact { pages } => {
            a11y::mark_untagged_artifacts(doc, pages).map_err(|e| EditError::Accessibility(e.to_string()))?;
        }
        Edit::LayoutTableToBlocks { object } => {
            a11y::layout_table_to_blocks(doc, *object).map_err(|e| EditError::Accessibility(e.to_string()))?;
        }
        Edit::AddPrinterMarks { pages, settings, replace } => {
            pdfcraft_edit::add_printer_marks(doc, pages, settings, *replace)?;
        }
        Edit::AddHeaderFooter { pages, settings, replace } => {
            let date = cx.today;
            pdfcraft_edit::add_header_footer(doc, pages, settings, *replace, &pdfcraft_edit::Context { date })?;
        }
        Edit::UpdateHeaderFooter { old, pages, settings } => {
            let date = cx.today;
            pdfcraft_edit::update_header_footer(doc, old, pages, settings, &pdfcraft_edit::Context { date })?;
        }
        Edit::AddWatermark { pages, settings, replace, file } => {
            let mut s = settings.clone();
            if let Some(f) = file {
                s.source = Some(mark_source(doc, f)?);
            }
            pdfcraft_edit::add_watermark(doc, pages, &s, *replace)?
        }
        Edit::AddBackground { pages, settings, replace, file } => {
            let mut s = settings.clone();
            if let Some(f) = file {
                s.source = Some(mark_source(doc, f)?);
            }
            pdfcraft_edit::add_background(doc, pages, &s, *replace)?
        }
        Edit::RemoveMarks { kind } => {
            let n = pdfcraft_model::pages(doc).len();
            if pdfcraft_edit::remove_marks(doc, &(0..n).collect::<Vec<_>>(), *kind)? == 0 {
                return Err(EditError::Edit(pdfcraft_edit::EditError::Invalid("there is nothing to remove".into())));
            }
        }
        Edit::RemoveBates => {
            let n = pdfcraft_model::pages(doc).len();
            if pdfcraft_edit::remove_bates(doc, &(0..n).collect::<Vec<_>>())? == 0 {
                return Err(EditError::Edit(pdfcraft_edit::EditError::Invalid(
                    "there are no marked Bates numbers to remove (ones PdfCraft added as headers and footers without the Bates marker come off with Remove header & footer)"
                        .into(),
                )));
            }
        }
        Edit::AddText { page, text } => {
            pdfcraft_edit::add_content(doc, *page, &AddedContent::Text(text.clone()))?;
        }
        Edit::AddImage { page, rect, name, bytes } => {
            let (image, natural) = embed_image(doc, name, bytes)?;
            let rect = match rect {
                Some(r) => *r,
                None => {
                    let p = pdfcraft_model::pages(doc).swap_remove(*page);
                    let (pw, ph) = p.display_size(doc);
                    let k = ((pw * 0.8) / natural.0).min((ph * 0.8) / natural.1).min(1.0);
                    let (w, h) = (natural.0 * k, natural.1 * k);
                    [(pw - w) / 2.0, (ph - h) / 2.0, (pw + w) / 2.0, (ph + h) / 2.0]
                }
            };
            pdfcraft_edit::add_content(doc, *page, &AddedContent::Image(pdfcraft_edit::AddedImage::new(rect, image)))?;
        }
        Edit::UpdateContent { page, index, content } => pdfcraft_edit::update_content(doc, *page, *index, content)?,
        Edit::DeleteContent { page, index } => pdfcraft_edit::delete_content(doc, *page, *index)?,
        Edit::ReplaceImage { page, index, name, bytes } => {
            let item = pdfcraft_edit::list_added(doc).into_iter().filter(|a| a.page == *page).nth(*index);
            let Some(AddedContent::Image(old)) = item.map(|a| a.content) else {
                return Err(EditError::Edit(pdfcraft_edit::EditError::Invalid("that item is not an image".into())));
            };
            let (image, _) = embed_image(doc, name, bytes)?;
            pdfcraft_edit::update_content(doc, *page, *index, &AddedContent::Image(pdfcraft_edit::AddedImage { image, ..old }))?;
        }
        Edit::PasteContent { page, content, file } => {
            let content = match content {
                AddedContent::Text(_) => content.clone(),
                AddedContent::Image(img) => {
                    let Some((name, bytes)) = file else {
                        return Err(EditError::Edit(pdfcraft_edit::EditError::Invalid("a pasted image needs its picture".into())));
                    };
                    // The same picture in this document (copied here, pasted here before, or an
                    // identical file): drawn again from the one image object rather than stored twice.
                    let image = if copy_image::is_picture(doc, img.image, bytes) {
                        img.image
                    } else {
                        match copy_image::added_picture(doc, bytes) {
                            Some(image) => image,
                            None => embed_image(doc, name, bytes)?.0,
                        }
                    };
                    AddedContent::Image(pdfcraft_edit::AddedImage { image, ..img.clone() })
                }
            };
            pdfcraft_edit::add_content(doc, *page, &content)?;
        }
        Edit::ApplyRedactions { pages } => {
            let model = pdfcraft_model::pages(doc);
            cx.redaction_marks.extend(
                pdfcraft_redact::marks(doc)
                    .into_iter()
                    .filter(|m| pages.as_ref().is_none_or(|p| p.contains(&m.page)))
                    .filter_map(|m| model.get(m.page).map(|p| (p.obj, m))),
            );
            let report = pdfcraft_redact::apply(doc, pages.as_deref())?;
            cx.redaction_overlays.extend(report.overlays);
            cx.redaction_elsewhere = Some(report.still_holding);
            cx.redaction_identification = report.identification;
        }
        Edit::ClearRedactions => {
            pdfcraft_redact::clear_marks(doc, None)?;
        }
        Edit::AddLink { page, rect, action, style } => {
            pdfcraft_annot::links::add(doc, *page, *rect, action, style)?;
        }
        Edit::SetLink { page, index, rect, action, style } => pdfcraft_annot::links::set(doc, *page, *index, *rect, action.as_ref(), style.as_ref())?,
        Edit::DeleteLink { page, index } => pdfcraft_annot::links::delete(doc, *page, *index)?,
        Edit::RemoveLinks { pages } => {
            if pdfcraft_annot::links::remove_all(doc, pages.as_deref())? == 0 {
                return Err(EditError::Edit(pdfcraft_edit::EditError::Invalid("there are no links to remove".into())));
            }
        }
        Edit::AddLinks { links, style } => {
            if pdfcraft_annot::links::add_many(doc, links, style)? == 0 {
                return Err(EditError::Edit(pdfcraft_edit::EditError::Invalid("no web addresses were found".into())));
            }
        }
        Edit::ImportData { name, bytes } if bytes.starts_with(b"%PDF-") => {
            check_import_permission(cx.permissions.as_ref(), true, false)?;
            let src = comment_source(bytes).map_err(|p| EditError::Source(format!("{name}: {p}")))?;
            import_pdf_comments(doc, &src)?;
        }
        Edit::ImportData { name, bytes } => {
            // An XFA form takes XFA data files (XDP, datasets, or a data document) as its data;
            // XFDF, FDF, Acrobat's XML and tables go the usual way.
            let text = (pdfcraft_xfa::read_packets(doc).ok().flatten().is_some()).then(|| decode_data_file(bytes)).flatten();
            match text {
                Some(Ok(text)) if is_xfa_data_file(&text) => {
                    let expect_root = cx.xfa.as_ref().and_then(|t| t.root.common.name.clone());
                    check_import_permission(cx.permissions.as_ref(), false, true)?;
                    let r = pdfcraft_xfa::import_data(doc, &text, expect_root.as_deref(), cx.xfa_datasets)
                        .map_err(|e| EditError::Write(e.to_string()))?;
                    cx.xfa_datasets = r.stream.or(cx.xfa_datasets);
                    cx.xfa_out.errors.extend(r.warnings);
                    cx.xfa_out.console.push(format!("Imported XFA data: {} node(s)", r.nodes));
                    xfa_after_data_change(doc, cx, true)?;
                }
                Some(Err(why)) if !bytes[..bytes.len().min(1024)].windows(5).any(|w| w == b"%PDF-") => return Err(EditError::Invalid(why)),
                _ => {
                    // A PDF with bytes before its header, within the 1,024 the reader allows, is read
                    // as a PDF when it is not a data file. A file the PDF reader cannot open keeps
                    // the data importer's error.
                    let mut data = doc.clone();
                    match pdfcraft_xfdf::import(&mut data, bytes) {
                        Ok(report) => {
                            check_import_permission(cx.permissions.as_ref(), report.comments > 0, report.fields > 0 || !report.rejected.is_empty())?;
                            // The importer hands back what the form refused. When that is all the
                            // file gave, nothing was imported: say so, and leave the document
                            // (and its Undo and Redo) as it was.
                            if report.fields == 0 && report.comments == 0 && !report.rejected.is_empty() {
                                return Err(pdfcraft_xfdf::DataError::Refused(listed_names(&report.rejected)).into());
                            }
                            note_skipped(&mut data, &report);
                            note_actions_dropped(&mut data, &report);
                            note_rejected(&mut data, &report);
                            *doc = data;
                        }
                        Err(e) if bytes[..bytes.len().min(1024)].windows(5).any(|w| w == b"%PDF-") => match comment_source(bytes) {
                            Ok(src) => {
                                check_import_permission(cx.permissions.as_ref(), true, false)?;
                                import_pdf_comments(doc, &src)?
                            }
                            Err(SourceProblem::Unreadable(_)) => return Err(e.into()),
                            Err(p) => return Err(EditError::Source(format!("{name}: {p}"))),
                        },
                        Err(e) => return Err(e.into()),
                    }
                }
            }
        }
        Edit::RemoveHidden { which } => {
            pdfcraft_redact::sanitize::remove_hidden(doc, which)?;
        }
        Edit::Sanitize => {
            pdfcraft_redact::sanitize::sanitize(doc)?;
        }
        Edit::Flatten { comments, fields } => {
            // An XFA form's fields baked into the pages: the XFA goes too, or Adobe's viewers
            // would lay the form out again from its template over the baked pages. A dynamic
            // form that was never laid out keeps its XFA: without it only placeholders remain.
            let shape = (*fields).then(|| pdfcraft_xfa::xfa_shape(doc)).flatten();
            let n = pdfcraft_model::pages(doc).len();
            pdfcraft_edit::flatten(doc, &(0..n).collect::<Vec<_>>(), *comments, *fields)?;
            match shape {
                Some(shape) if shape.strippable() => strip_xfa(doc, cx)?,
                Some(_) => cx.xfa_removed.push("The XFA was kept: this dynamic form was not laid out, so its fields were not baked in".into()),
                None => {}
            }
        }
        Edit::XfaToStatic => {
            let Some(shape) = pdfcraft_xfa::xfa_shape(doc) else {
                return Err(EditError::Invalid("this document is not an XFA form".into()));
            };
            if !shape.strippable() {
                return Err(EditError::Invalid("this dynamic XFA form was not laid out, so there is no static form to keep".into()));
            }
            strip_xfa(doc, cx)?;
        }
        Edit::FlattenFillSign => {
            let n = pdfcraft_model::pages(doc).len();
            pdfcraft_edit::flatten_fill_sign(doc, &(0..n).collect::<Vec<_>>())?;
        }
        Edit::Protect(p) => {
            p.validate()?;
            let seed = cx.entropy()?;
            // Without a permissions password nothing is restricted, so the owner password is a
            // random one nobody needs.
            let random_owner = match p.permissions_password {
                Some(_) => String::new(),
                None => cx.entropy()?.iter().map(|b| format!("{b:02x}")).collect(),
            };
            let params = pdfcraft_cos::NewEncryption {
                algorithm: p.algorithm,
                user_password: p.open_password.as_deref().unwrap_or(""),
                owner_password: p.permissions_password.as_deref().unwrap_or(&random_owner),
                permissions: p.permission_bits(),
                encrypt_metadata: p.encrypt_metadata,
                seed,
            };
            // RC4-40 and RC4-128 are refused by `set_encryption` (RFC 7465); the legacy
            // entry point is only for a file that must stay readable by a reader without AES.
            if params.algorithm.is_legacy() {
                doc.set_encryption_legacy(&params).map_err(|e| EditError::Protection(e.to_string()))?;
            } else {
                doc.set_encryption(&params).map_err(|e| EditError::Protection(e.to_string()))?;
            }
        }
        Edit::RemoveProtection => {
            if doc.output_handler().is_none() {
                return Err(EditError::Protection("the document isn't protected".into()));
            }
            doc.remove_encryption();
        }
        Edit::Batch { edits, .. } => run_batch(doc, edits, cx)?,
    }
    Ok(())
}

/// Apply an edit batch while keeping reset deferral scoped to adjacent script writeback.
fn run_batch(doc: &mut pdfcraft_cos::Document, edits: &[Edit], cx: &mut EditCtx) -> Result<(), EditError> {
    // A form-script event runs on its own: in a batch, its scripts and those the batch's
    // value edits run afterwards (change, exit) would interleave, an exit running twice.
    if edits.iter().any(|e| matches!(e, Edit::XfaEvent { .. })) {
        return Err(EditError::Invalid("a form script event can't be part of a batch of edits".into()));
    }
    // Only contiguous resets immediately preceding script value writeback can
    // defer callbacks. Other edits may read calculated values during validation.
    let mut script_writeback = vec![false; edits.len()];
    let mut writes_values = false;
    for (index, edit) in edits.iter().enumerate().rev() {
        match edit {
            Edit::ResetForm { .. } => script_writeback[index] = writes_values,
            Edit::ApplyScriptChanges { changes } => writes_values = changes.iter().any(|change| change.value.is_some()),
            _ => writes_values = false,
        }
    }
    let deferred = cx.defer_reset_callbacks;
    for (index, e) in edits.iter().enumerate() {
        cx.defer_reset_callbacks = script_writeback[index];
        let result = run_edit(doc, e, cx);
        cx.defer_reset_callbacks = deferred;
        result?;
        if let Some(js) = cx.js.as_mut() {
            if js.refused.is_some() {
                break;
            }
            js.refresh_after_batch_edit(doc, e);
        }
    }
    Ok(())
}
