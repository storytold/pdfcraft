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
    /// The page has invisible text that cannot all be taken off without changing what shows. The
    /// page was left as it was.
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

    /// The 0-based pages left alone because they cannot be cleared, in page order.
    pub fn refused_pages(&self) -> Vec<usize> {
        self.pages.iter().filter(|p| p.outcome == PageOutcome::Refused).map(|p| p.page).collect()
    }
}

impl Session {
    /// What [`Self::remove_recognized_text`] would do to `pages` (0-based; empty: every page),
    /// changing nothing. A page out of range is an error. Works on a document that cannot be
    /// changed too, so a person can be told what is there before being told it cannot go.
    pub fn check_recognized_text(&self, id: DocId, pages: &[usize]) -> Result<RemoveReport, EditError> {
        let doc = self.get(id).ok_or_else(|| EditError::Invalid("no such document".into()))?;
        let count = doc.info.pages.len();
        let chosen = chosen_pages(pages, count)?;
        Ok(RemoveReport {
            pages: chosen
                .into_iter()
                .map(|page| {
                    let outcome = match doc.invisible_text(page) {
                        pdfcraft_edit::InvisibleText::None => PageOutcome::NoRecognizedText,
                        pdfcraft_edit::InvisibleText::Stays => PageOutcome::Refused,
                        pdfcraft_edit::InvisibleText::Removable => PageOutcome::Removed { this_app: doc.has_recognized_text_layer(page) },
                    };
                    PageResult { page, outcome }
                })
                .collect(),
        })
    }

    /// Scan & OCR ▸ Remove recognized text: take the invisible text off `pages` (0-based; empty:
    /// every page) as one undoable step, leaving the scan and everything that shows. Pages that
    /// have none, and pages whose invisible text cannot all come off, are left as they are and
    /// reported in the result; the other pages are still done. Nothing to do adds no undo step.
    ///
    /// A document that cannot be edited, or whose security forbids changes, is refused before
    /// anything is looked at, and a page out of range is an error.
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
        let doc = self.get(id).ok_or_else(|| EditError::Invalid("no such document".into()))?;
        if !doc.editable() {
            return Err(EditError::ReadOnly(doc.read_only_reason.clone().unwrap_or_default()));
        }
        if !doc.allows_modification() {
            return Err(EditError::NotPermitted("changes to the document"));
        }
        let report = self.check_recognized_text(id, pages)?;
        let edits: Vec<Edit> = report
            .pages
            .iter()
            .filter(|p| matches!(p.outcome, PageOutcome::Removed { .. }))
            .map(|p| Edit::RemoveInvisibleText { page: p.page })
            .collect();
        let edit = (!edits.is_empty()).then(|| Edit::Batch { label: "Remove recognized text".into(), edits });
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
