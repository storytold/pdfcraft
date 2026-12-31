//! "Copy text" on a comment: its note, or for a text markup without one, the page text it marks.

use super::{DocId, DocumentCopyJob, PdfCraftApp};
use pdfcraft_render::PageText;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The page text layers a view has read.
pub(crate) type Texts = HashMap<usize, Arc<PageText>>;
use pdfcraft_render::{Annotation, DocInfo, PageInfo};

/// A mark's covered quads and the page they lie on, taken for a copy that reads the text elsewhere.
pub(crate) struct Mark {
    pub(crate) page: usize,
    pub(crate) info: PageInfo,
    pub(crate) quads: Vec<[f32; 8]>,
}

fn has_note(a: &Annotation) -> bool {
    a.contents.as_deref().is_some_and(|c| !c.trim().is_empty())
}

fn marks_text(a: &Annotation) -> bool {
    matches!(a.subtype.as_str(), "Highlight" | "Underline" | "StrikeOut" | "Squiggly") && !a.quads.is_empty()
}

/// Whether "Copy text" on `a` has something to copy as far as is known now: its note, or for a
/// text markup, text under it (not yet known when the page's text layer isn't read).
pub(crate) fn copy_text_available(texts: &Texts, failed: &HashSet<usize>, info: &DocInfo, a: &Annotation) -> bool {
    if has_note(a) {
        return true;
    }
    if !marks_text(a) {
        return false;
    }
    match (texts.get(&a.page), info.pages.get(a.page)) {
        (Some(text), Some(page)) => !text.text_in_quads(page, &a.quads).is_empty(),
        (None, Some(_)) => !failed.contains(&a.page),
        _ => false,
    }
}

impl PdfCraftApp {
    /// "Copy text" of comment `(page, index)` in view `i`. A note is copied as it is. A text
    /// markup without one copies the text it marks, which the document must allow copying; a
    /// page whose text is not read yet is read off the UI thread. An empty copy says so and leaves
    /// the clipboard alone.
    pub(crate) fn copy_comment_text(&mut self, i: usize, page: usize, index: usize) {
        self.cancel_text_copies();
        let Some(view) = self.views.get(i) else { return };
        let id = view.id;
        let Some(doc) = self.session.get(id) else { return };
        let Some(a) = doc.info.annotations.iter().find(|a| (a.page, a.index) == (page, index)) else { return };
        let (note, marks, quads) = (has_note(a).then(|| a.contents.clone()).flatten(), marks_text(a), a.quads.clone());
        let info = doc.info.pages.get(page).cloned();
        if let Some(note) = note {
            self.put_text(&note);
            return;
        }
        let Some(info) = info.filter(|_| marks) else { return self.notify_tr(NOTHING) };
        if !self.may_copy(id) {
            return;
        }
        let mark = Mark { page, info, quads };
        let Some(view) = self.views.get(i) else { return };
        let read = view.session.texts.get(&page).map(|t| t.text_in_quads(&mark.info, &mark.quads));
        let failed = view.session.text_failed.contains(&page);
        match read {
            Some(text) => self.put_marked(&text),
            None if failed => self.notify_tr(NOTHING),
            None => self.submit_marked(i, id, mark),
        }
    }

    fn submit_marked(&mut self, i: usize, id: DocId, mark: Mark) {
        let job = self.views.get(i).and_then(|v| Some(DocumentCopyJob::of_mark(v, self.session.get(id)?, mark)));
        if let Some(job) = job {
            self.submit_text_copy(id, job);
        }
    }

    /// Puts the marked `text` on the clipboard, or says there is none.
    pub(crate) fn put_marked(&mut self, text: &str) {
        if text.is_empty() {
            self.notify_tr(NOTHING);
        } else {
            self.put_text(text);
        }
    }
}

const NOTHING: &str = "There is no text to copy";
