// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer). Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.

//! Scan & OCR ▸ Remove recognized text: take the invisible text of an earlier recognition off the
//! chosen pages and leave the scanned picture as it is.
//!
//! What goes, and what has to stay, is decided by [`pdfcraft_edit::invisible_text`] and taken off
//! by [`Edit::RemoveInvisibleText`]; this module only chooses the pages, tells the person what
//! happened to each one, and makes the whole run one undoable step. A page whose invisible text
//! cannot all go (drawn together with what shows, marked with a replacement text, in a damaged
//! stream) is left exactly as it is and is named in the result with the reason.

use crate::{DocId, Edit, EditError, Session};

/// What happened to one page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageOutcome {
    /// The page's recognized text went (or, in a check, would go). `this_app`: it was the layer
    /// this app's Recognize text writes, not another program's.
    Removed { this_app: bool },
    /// The page has no invisible text.
    NoRecognizedText,
    /// The page has invisible text that cannot all be taken off without changing what shows, or
    /// its content could not be read whole. The page was left as it was.
    Refused,
}

/// One chosen page and what became of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageResult {
    /// 0-based page.
    pub page: usize,
    pub outcome: PageOutcome,
}

/// Why a [`PageOutcome::Refused`] page was left alone, in words for the person.
pub const REFUSED_WHY: &str = "its content could not all be read, or some of its invisible text is drawn together with text that shows, is marked with a replacement text, \
                               or sits in content that cannot be rewritten whole, so taking it off could change the page";

/// The name of the undo step a removal makes, one of [`crate::BATCH_LABELS`].
pub const LABEL: &str = "Remove recognized text";

/// The wordings above that reach a person, for the translation gaps report.
pub const WORDINGS: &[&str] = &[REFUSED_WHY];

/// What [`Session::remove_recognized_text`] did, page by page in page order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoveReport {
    pub pages: Vec<PageResult>,
}

impl RemoveReport {
    fn count(&self, f: impl Fn(&PageOutcome) -> bool) -> usize {
        self.pages.iter().filter(|p| f(&p.outcome)).count()
    }

    /// Pages whose recognized text went (or would go).
    pub fn removed(&self) -> usize {
        self.count(|o| matches!(o, PageOutcome::Removed { .. }))
    }

    /// Pages left alone because their invisible text cannot all come off.
    pub fn refused(&self) -> usize {
        self.count(|o| *o == PageOutcome::Refused)
    }

    /// Pages that had no recognized text.
    pub fn without_text(&self) -> usize {
        self.count(|o| *o == PageOutcome::NoRecognizedText)
    }

    /// The one edit that takes the recognized text off the pages this report found removable
    /// (`None` when there are none), for a caller that checked pages earlier and applies the result
    /// itself.
    pub fn edit(&self) -> Option<Edit> {
        let pages: Vec<usize> = self.pages.iter().filter(|p| matches!(p.outcome, PageOutcome::Removed { .. })).map(|p| p.page).collect();
        (!pages.is_empty()).then(|| Edit::Batch { label: LABEL.into(), edits: vec![Edit::RemoveInvisibleText { pages }] })
    }

    /// The 0-based pages left alone because they cannot be cleared, in page order.
    pub fn refused_pages(&self) -> Vec<usize> {
        self.pages.iter().filter(|p| p.outcome == PageOutcome::Refused).map(|p| p.page).collect()
    }
}

/// The pages of one document, found once, so their recognized text can be read page by page without
/// walking the page tree again for each ([`Session::recognized_text_on`]). It answers for the
/// document as it was when this was made; after a change, make another.
#[derive(Clone, Debug)]
pub struct RecognizedTextPages {
    doc: DocId,
    /// The document's content and edit generations: a change to the pages, or a save that replaced
    /// the object graph the cached pages refer into.
    generation: (u64, u64),
    /// `None` when they can't be read as shown: there is no editor, or the page tree is damaged
    /// and leads to other pages.
    pages: Option<Vec<pdfcraft_model::Page>>,
}

fn stamp(doc: &crate::Document) -> (u64, u64) {
    (doc.content_generation(), doc.edit_generation())
}

impl RecognizedTextPages {
    /// Whether `session` still holds the document in the state these pages were found in, so
    /// [`Session::recognized_text_on`] answers from them rather than refusing.
    pub fn is_current(&self, session: &Session) -> bool {
        session.get(self.doc).is_some_and(|d| stamp(d) == self.generation)
    }
}

impl Session {
    /// The pages of `id` for [`Self::recognized_text_on`].
    pub fn recognized_text_pages(&self, id: DocId) -> Result<RecognizedTextPages, EditError> {
        let doc = self.get(id).ok_or_else(|| EditError::Invalid("no such document".into()))?;
        let pages = doc.editor.as_ref().map(|e| pdfcraft_model::pages(&e.cos)).filter(|walked| walked.len() == doc.info.pages.len());
        Ok(RecognizedTextPages { doc: id, generation: stamp(doc), pages })
    }

    /// What removing would do to `page` (0-based) of `pages`. A page that can't be read counts as
    /// refused, never as clear: one past the end, and every page of a document closed or changed
    /// since `pages` was made, without an editor, or whose page tree is damaged.
    pub fn recognized_text_on(&self, pages: &RecognizedTextPages, page: usize) -> PageOutcome {
        let doc = self.get(pages.doc).filter(|d| stamp(d) == pages.generation);
        let Some((editor, found)) = doc.and_then(|d| d.editor.as_ref()).zip(pages.pages.as_ref().and_then(|all| all.get(page))) else {
            return PageOutcome::Refused;
        };
        match pdfcraft_edit::page_invisible_text(&editor.cos, found) {
            pdfcraft_edit::InvisibleText::None => PageOutcome::NoRecognizedText,
            pdfcraft_edit::InvisibleText::Stays => PageOutcome::Refused,
            pdfcraft_edit::InvisibleText::Removable => {
                PageOutcome::Removed { this_app: pdfcraft_edit::page_has_recognized_text_layer(&editor.cos, found) }
            }
        }
    }

    /// What [`Self::remove_recognized_text`] would do to `pages` (0-based; empty: every page),
    /// changing nothing. A page out of range is an error. Works on a document that cannot be
    /// changed too, so a person can be told what is there before being told it cannot go; one
    /// that cannot be read for editing at all, or whose damaged page tree leads to other pages than
    /// the ones shown, has every page refused, not reported as clear.
    pub fn check_recognized_text(&self, id: DocId, pages: &[usize]) -> Result<RemoveReport, EditError> {
        let doc = self.get(id).ok_or_else(|| EditError::Invalid("no such document".into()))?;
        let count = doc.info.pages.len();
        let chosen = chosen_pages(pages, count)?;
        let found = self.recognized_text_pages(id)?;
        Ok(RemoveReport { pages: chosen.into_iter().map(|page| PageResult { page, outcome: self.recognized_text_on(&found, page) }).collect() })
    }

    /// Whether the text of `id` may be removed at all: an error naming why not
    /// when it cannot be edited, its security forbids changes, or its damaged page tree leads to
    /// other pages than the ones shown.
    pub fn check_remove_allowed(&self, id: DocId) -> Result<(), EditError> {
        let doc = self.get(id).ok_or_else(|| EditError::Invalid("no such document".into()))?;
        if !doc.editable() {
            return Err(EditError::ReadOnly(doc.read_only_reason.clone().unwrap_or_default()));
        }
        if !doc.allows_modification() {
            return Err(EditError::NotPermitted("changes to the document"));
        }
        doc.check_page_tree()
    }

    /// Scan & OCR ▸ Remove recognized text: take the invisible text off `pages` (0-based; empty:
    /// every page) as one undoable step, leaving the scan and everything that shows. Pages that
    /// have none, and pages whose invisible text cannot all come off, are left as they are and
    /// reported in the result; the other pages are still done. Nothing to do adds no undo step.
    ///
    /// A document that cannot be edited, whose security forbids changes, or whose page tree is
    /// damaged ([`Self::check_remove_allowed`]) is refused before anything is looked at, and a page out of range is an error.
    pub fn remove_recognized_text(&mut self, id: DocId, pages: &[usize]) -> Result<RemoveReport, EditError> {
        let (report, edit) = self.plan_remove_recognized_text(id, pages)?;
        if let Some(edit) = edit {
            self.apply(id, edit)?;
        }
        Ok(report)
    }

    /// What [`Self::remove_recognized_text`] would do and the one edit that does it (`None` when
    /// no page has anything to remove), with the same refusals and nothing changed. For a caller
    /// that applies edits through its own path, such as the app, which keeps its views in step.
    pub fn plan_remove_recognized_text(&self, id: DocId, pages: &[usize]) -> Result<(RemoveReport, Option<Edit>), EditError> {
        self.check_remove_allowed(id)?;
        let report = self.check_recognized_text(id, pages)?;
        let edit = report.edit();
        Ok((report, edit))
    }
}

/// `pages` sorted and without repeats; every page of a document of `count` pages when empty.
fn chosen_pages(pages: &[usize], count: usize) -> Result<Vec<usize>, EditError> {
    if let Some(&bad) = pages.iter().find(|&&p| p >= count) {
        return Err(EditError::Edit(pdfcraft_edit::EditError::NoSuchPage(bad)));
    }
    let mut chosen: Vec<usize> = if pages.is_empty() { (0..count).collect() } else { pages.to_vec() };
    chosen.sort_unstable();
    chosen.dedup();
    Ok(chosen)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdfcraft_testkit::Pdf;

    fn one_page() -> (Session, DocId) {
        let pdf = Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
            .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>")
            .stream("", "BT /F1 12 Tf 3 Tr 20 20 Td (words) Tj ET\n")
            .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
        let mut s = Session::new();
        let id = s.open("one.pdf", None, std::sync::Arc::new(pdf.build()), None).unwrap();
        (s, id)
    }

    #[test]
    fn the_undo_step_name_is_one_the_catalogues_translate() {
        assert!(crate::BATCH_LABELS.contains(&LABEL));
        let (mut s, id) = one_page();
        s.remove_recognized_text(id, &[]).unwrap();
        let label = s.get(id).unwrap().undo_label().cloned().unwrap();
        assert!(crate::BATCH_LABELS.contains(&label.as_str()), "{}", label.as_str());
    }

    #[test]
    fn a_document_that_cannot_be_edited_is_said_not_to_allow_removal() {
        let (mut s, id) = one_page();
        assert!(s.check_remove_allowed(id).is_ok());
        s.doc_mut(id).unwrap().editor = None;
        assert!(matches!(s.check_remove_allowed(id), Err(EditError::ReadOnly(_))));
    }

    /// A document the renderer opened but the editing parser did not has nothing looked at, so a
    /// check can't say its pages hold no recognized text.
    #[test]
    fn a_document_without_an_editor_is_not_reported_as_having_no_recognized_text() {
        let (mut s, id) = one_page();
        assert_eq!(s.check_recognized_text(id, &[]).unwrap().pages[0].outcome, PageOutcome::Removed { this_app: false });
        s.doc_mut(id).unwrap().editor = None;
        assert_eq!(s.check_recognized_text(id, &[]).unwrap().pages[0].outcome, PageOutcome::Refused);
    }
}
