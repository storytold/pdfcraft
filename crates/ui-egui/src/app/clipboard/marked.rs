//! "Copy text" on a comment: its note, or for a text markup without one, the page text it marks.

use super::{DocId, DocumentCopyJob, PdfCraftApp};
use crate::canvas::PageSession;
use pdfcraft_render::{Annotation, DocInfo, MAX_MARK_QUADS, PageInfo, PageText};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// A mark's covered quads and the page they lie on, taken for a copy that reads the text elsewhere.
pub(crate) struct Mark {
    pub(crate) page: usize,
    pub(crate) info: PageInfo,
    pub(crate) quads: Vec<[f32; 8]>,
}

/// What "Copy text" can do for a comment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CopyText {
    /// There is a note, or text to read under the mark.
    Ready,
    /// The comment has no note and marks no text.
    NoText,
    /// The page's text could not be read.
    Unreadable,
    /// The mark has more quads than are read.
    TooLarge,
}

impl CopyText {
    /// Why nothing can be copied, `None` when something can.
    pub(crate) fn reason(self) -> Option<String> {
        match self {
            CopyText::Ready => None,
            CopyText::NoText => Some(tl!("There is no text to copy").to_string()),
            CopyText::Unreadable => Some(tl!("The page's text could not be read").to_string()),
            CopyText::TooLarge => Some(tl!("The marked text is too large to copy").to_string()),
        }
    }
}

fn has_note(a: &Annotation) -> bool {
    a.contents.as_deref().is_some_and(|c| !c.trim().is_empty())
}

/// A text markup's state before any text is looked at: `Ready` only for a markup with quads within the cap.
fn markup(a: &Annotation) -> CopyText {
    let kind = matches!(a.subtype.as_str(), "Highlight" | "Underline" | "StrikeOut" | "Squiggly");
    if !kind || a.quads.is_empty() {
        CopyText::NoText
    } else if a.quads.len() > MAX_MARK_QUADS {
        CopyText::TooLarge
    } else {
        CopyText::Ready
    }
}

/// One mark's last answer to "does it cover text", valid for the text layer and quads it was made for.
struct Seen {
    text: Arc<PageText>,
    quads: Vec<[f32; 8]>,
    covers: bool,
}

/// Per page session: whether each mark covers text, so a menu open on every frame tests a mark's glyphs once.
/// An entry is dropped with the page's text layer, which an edit replaces.
#[derive(Default)]
pub(crate) struct MarkCover {
    seen: RefCell<HashMap<(usize, usize), Seen>>,
    scans: Cell<usize>,
}

impl MarkCover {
    fn covers(&self, text: &Arc<PageText>, page: &PageInfo, a: &Annotation) -> bool {
        let key = (a.page, a.index);
        if let Some(seen) = self.seen.borrow().get(&key)
            && Arc::ptr_eq(&seen.text, text)
            && seen.quads == a.quads
        {
            return seen.covers;
        }
        self.scans.set(self.scans.get().saturating_add(1));
        let covers = text.quads_cover_text(page, &a.quads);
        let mut seen = self.seen.borrow_mut();
        seen.retain(|(p, _), s| *p != a.page || Arc::ptr_eq(&s.text, text));
        seen.insert(key, Seen { text: Arc::clone(text), quads: a.quads.clone(), covers });
        covers
    }

    #[cfg(test)]
    pub(crate) fn scans(&self) -> usize {
        self.scans.get()
    }
}

/// The parts of a page session that decide "Copy text", borrowed apart so a panel can ask while holding another
/// part of the session.
#[derive(Clone, Copy)]
pub(crate) struct TextFields<'a> {
    pub texts: &'a HashMap<usize, Arc<PageText>>,
    pub failed: &'a HashSet<usize>,
    pub cover: &'a MarkCover,
}

impl TextFields<'_> {
    /// What "Copy text" can do for `a`: cheap enough to ask every frame a menu is open.
    pub(crate) fn copy_text_state(self, info: &DocInfo, a: &Annotation) -> CopyText {
        if has_note(a) {
            return CopyText::Ready;
        }
        let kind = markup(a);
        if kind != CopyText::Ready {
            return kind;
        }
        match (self.texts.get(&a.page), info.pages.get(a.page)) {
            (Some(text), Some(page)) if self.cover.covers(text, page, a) => CopyText::Ready,
            (Some(_), Some(_)) => CopyText::NoText,
            (None, Some(_)) if self.failed.contains(&a.page) => CopyText::Unreadable,
            (None, Some(_)) => CopyText::Ready,
            _ => CopyText::NoText,
        }
    }
}

impl PageSession {
    pub(crate) fn text_fields(&self) -> TextFields<'_> {
        TextFields { texts: &self.texts, failed: &self.text_failed, cover: &self.mark_cover }
    }

    pub(crate) fn copy_text_state(&self, info: &DocInfo, a: &Annotation) -> CopyText {
        self.text_fields().copy_text_state(info, a)
    }
}

impl PdfCraftApp {
    /// "Copy text" of comment `(page, index)` in view `i`. A note is copied as it is. A text
    /// markup without one copies the text it marks, which the document must allow copying; a
    /// page whose text is not read yet is read off the UI thread. Nothing to copy says why and
    /// leaves the clipboard alone.
    pub(crate) fn copy_comment_text(&mut self, i: usize, page: usize, index: usize) {
        self.cancel_text_copies();
        let Some(view) = self.views.get(i) else { return };
        let id = view.id;
        let Some(doc) = self.session.get(id) else { return };
        let Some(a) = doc.info.annotations.iter().find(|a| (a.page, a.index) == (page, index)) else { return };
        if has_note(a) {
            let note = a.contents.clone().unwrap_or_default();
            self.put_text(&note);
            return;
        }
        let (kind, quads, info) = (markup(a), a.quads.clone(), doc.info.pages.get(page).cloned());
        let Some(info) = info.filter(|_| kind == CopyText::Ready) else { return self.say_no_copy(kind) };
        if !self.may_copy(id) {
            return;
        }
        let mark = Mark { page, info, quads };
        let Some(view) = self.views.get(i) else { return };
        let read = view.session.texts.get(&page).map(|t| t.text_in_quads(&mark.info, &mark.quads));
        match read {
            Some(text) => self.put_marked(Some(&text)),
            None if view.session.text_failed.contains(&page) => self.put_marked(None),
            None => self.submit_marked(i, id, mark),
        }
    }

    fn submit_marked(&mut self, i: usize, id: DocId, mark: Mark) {
        let job = self.views.get(i).and_then(|v| Some(DocumentCopyJob::of_mark(v, self.session.get(id)?, mark)));
        if let Some(job) = job {
            self.submit_text_copy(id, job);
        }
    }

    /// Puts the marked `text` on the clipboard; an empty one says there is none, and `None` (the page could not
    /// be read) says so, either way leaving the clipboard as it was.
    pub(crate) fn put_marked(&mut self, text: Option<&str>) {
        match text {
            Some(text) if !text.is_empty() => {
                if let Some(clip) = &mut self.page_clipboard {
                    clip.superseded_by_clip = Some(crate::create_ui::Clip::Text(text.to_owned()));
                }
                self.put_text(text);
            }
            Some(_) => self.say_no_copy(CopyText::NoText),
            None => self.say_no_copy(CopyText::Unreadable),
        }
    }

    fn say_no_copy(&mut self, why: CopyText) {
        if let Some(reason) = why.reason() {
            self.notify(reason);
        }
    }
}
