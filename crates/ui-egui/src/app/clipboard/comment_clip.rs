//! Copied comments on the system clipboard: text a person can read, beside the XFDF in PdfCraft's own format.

use std::collections::HashMap;
use std::sync::Arc;

use craft::platform::clipboard::{ClipFormat, Flavor};
use pdfcraft_render::{Annotation, PageRenderer, PageText};

use super::marked::{CopyText, has_note, markup};
use super::{DocView, PdfCraftApp, copy_refused};

/// The flavour that carries copied comments' XFDF between PdfCraft windows and processes.
static COMMENTS: ClipFormat =
    ClipFormat { mime: "application/x-pdfcraft-comments-v1", macos: "com.storytold.pdfcraft.comments.v1", windows: "PdfCraft Comments v1" };

/// The most pages a copy reads from the file on the UI thread when their text is not loaded; markups on further pages
/// give their note or type name only, and the copy says words were left out.
const MAX_PAGE_READS: usize = 16;

fn comments_mime() -> &'static str {
    COMMENTS.register();
    COMMENTS.mime
}

/// The XFDF in a flavour's bytes, which a Windows read may end with NULs.
fn xfdf_of(data: &[u8]) -> Option<String> {
    let end = data.iter().rposition(|b| *b != 0).map_or(0, |at| at + 1);
    let text = std::str::from_utf8(data.get(..end)?).ok()?;
    pdfcraft_engine::is_xfdf_comments(text).then(|| text.to_owned())
}

/// `text` as copying and pasting compare it: `\n` line ends, no trailing blanks or NULs.
pub(super) fn normal(text: &str) -> String {
    text.replace("\r\n", "\n").trim_end_matches(|c: char| c == '\0' || c.is_whitespace()).to_owned()
}

/// The readable text of copied comments, and whether page words were left out: because the document forbids copying
/// (`withheld`), or because a page or the work limit could not be read (`left_out`).
struct Readable {
    text: String,
    withheld: bool,
    left_out: bool,
}

/// Reads the page text under text markups, from the view's layers or else from the file.
struct Words<'a> {
    view: &'a DocView,
    doc: &'a pdfcraft_engine::Document,
    read: HashMap<usize, Option<Arc<PageText>>>,
    renderer: Option<PageRenderer>,
    /// Quad-by-glyph tests still allowed across the whole copy.
    work_left: usize,
    left_out: bool,
}

impl Words<'_> {
    fn page_text(&mut self, page: usize) -> Option<Arc<PageText>> {
        if let Some(text) = self.view.session.texts.get(&page) {
            return Some(text.clone());
        }
        if self.view.session.text_failed.contains(&page) {
            return None;
        }
        if let Some(read) = self.read.get(&page) {
            return read.clone();
        }
        if self.read.len() >= MAX_PAGE_READS {
            return None;
        }
        let doc = self.doc;
        let renderer = self.renderer.get_or_insert_with(|| {
            let config = pdfcraft_render::RenderConfig { password: doc.password.as_deref().map(Arc::from), ..Default::default() };
            PageRenderer::new(doc.bytes.clone(), config)
        });
        let request =
            pdfcraft_render::RenderRequest { page, kind: pdfcraft_render::RequestKind::Text, tile: None, scale: 1.0, tag: 0, preview: false };
        let text = renderer.render(request).text;
        self.read.insert(page, text.clone());
        text
    }

    /// The words `a` covers; `None` when it is not a text markup or covers none. Words the copy could not read (page
    /// limit, unreadable or cut-short page text, work limit) set `left_out`.
    fn covered(&mut self, a: &Annotation) -> Option<String> {
        if markup(a) != CopyText::Ready {
            return None;
        }
        let page = self.doc.info.pages.get(a.page)?;
        let Some(text) = self.page_text(a.page).filter(|t| !t.truncated) else {
            self.left_out = true;
            return None;
        };
        let work = a.quads.len().saturating_mul(text.glyphs.len());
        if work > self.work_left {
            self.left_out = true;
            return None;
        }
        self.work_left -= work;
        let words = text.text_in_quads(page, &a.quads);
        Some(words.trim().to_owned()).filter(|w| !w.is_empty())
    }
}

/// Per comment of `keys` in page order, the words a text markup covers (when the document allows copying) then its
/// note, else its type name; the comments apart by a blank line.
fn readable(view: &DocView, doc: &pdfcraft_engine::Document, keys: &[(usize, usize)]) -> Readable {
    let mut keys = keys.to_vec();
    keys.sort_unstable();
    keys.dedup();
    let by_key: HashMap<(usize, usize), &Annotation> = doc.info.annotations.iter().map(|a| ((a.page, a.index), a)).collect();
    let allowed = doc.allows_copying();
    let mut words = Words { view, doc, read: HashMap::new(), renderer: None, work_left: pdfcraft_render::MAX_MARK_WORK, left_out: false };
    let mut withheld = false;
    let mut blocks = Vec::new();
    for a in keys.iter().filter_map(|k| by_key.get(k)) {
        let mut parts = Vec::new();
        if allowed {
            parts.extend(words.covered(a));
        } else {
            withheld |= markup(a) == CopyText::Ready;
        }
        if has_note(a) {
            parts.extend(a.contents.as_deref().map(str::trim).map(str::to_owned));
        }
        blocks.push(if parts.is_empty() { tl!(crate::comments_panel::kind_label(a)).to_string() } else { parts.join("\n") });
    }
    Readable { text: blocks.join("\n\n"), withheld, left_out: words.left_out }
}

/// The readable text of a comment copy, and whether page words are left out of it, to tell once the copy has been
/// written.
#[derive(Default)]
pub(super) struct ReadableCopy {
    pub text: Option<String>,
    pub left_out: bool,
}

impl PdfCraftApp {
    /// The readable text for copying comments `keys` of tab `i`; says so when the document forbids copying its words.
    pub(super) fn comments_readable(&mut self, i: usize, keys: &[(usize, usize)]) -> ReadableCopy {
        let Some((view, doc)) = self.views.get(i).and_then(|view| Some((view, self.session.get(view.id)?))) else { return ReadableCopy::default() };
        let Readable { text, withheld, left_out } = readable(view, doc, keys);
        if withheld {
            self.notify(copy_refused().to_string());
        }
        ReadableCopy { text: Some(text).filter(|t| !t.is_empty()), left_out: left_out && !withheld }
    }

    /// Says that page words were left out of a copy that reached the clipboard.
    pub(super) fn notify_words_left_out(&mut self) {
        self.notify(tl!("The marked words of some comments were left out; those comments were copied with their note or type only").to_string());
    }

    /// Puts copied comments on the system clipboard in one write: `readable` as text, and `xfdf` in PdfCraft's format.
    pub(super) fn put_comments(&mut self, xfdf: &str, readable: Option<&str>) -> bool {
        COMMENTS.register();
        // X11 checks ownership using the first flavour (plus text/HTML). Lead with the comments
        // so an external copy of the same readable text without XFDF cannot look like ours.
        let mut flavors = vec![COMMENTS.flavor(xfdf.as_bytes().to_vec())];
        flavors.extend(readable.map(Flavor::text));
        self.put_flavors(&flavors)
    }

    /// The copied comments `text` (what Paste delivered, if any) stands for: the XFDF flavour of the system clipboard
    /// when it is readable now, holds one and `text` is its text or absent; else the XFDF of the last copy that reached
    /// the clipboard when `text` is the readable text written with it and nothing has been copied since.
    pub(super) fn own_comments(&mut self, text: Option<&str>) -> Option<String> {
        let text = text.map(normal);
        if self.clipboard.readable_any_time()
            && let Some(xfdf) = self.system_comments(text.as_deref())
        {
            return Some(xfdf);
        }
        let written = self.comment_clip_written.as_ref()?;
        if text.as_deref() != Some(written.text.as_str()) {
            return None;
        }
        let xfdf = written.xfdf.clone();
        self.holds_own_write().then_some(xfdf)
    }

    /// Identical text is not proof of ownership, so this asks the backend's owner signal when it has one; a window-only
    /// or web clipboard can tell nothing beyond the text, and then the text decides. One check only, as each may read
    /// the clipboard on the UI thread: `holds_ours` on a process-wide backend (it asks that same signal for this write),
    /// else `owns`.
    fn holds_own_write(&mut self) -> bool {
        if self.clipboard.backend_mut().process_wide().is_some() {
            self.clipboard.holds_ours()
        } else {
            self.clipboard.backend_mut().owns() != Some(false)
        }
    }

    fn system_comments(&mut self, text: Option<&str>) -> Option<String> {
        let xfdf = self.clipboard.read(&[comments_mime()]).ok().flatten().and_then(|flavor| xfdf_of(&flavor.data))?;
        let Some(text) = text else { return Some(xfdf) };
        let held = self.clipboard.read_text().ok().flatten().map(|held| normal(&held));
        (held.as_deref() == Some(text)).then_some(xfdf)
    }
}

#[cfg(test)]
mod tests {
    use super::{normal, xfdf_of};

    const XFDF: &str = "<?xml version=\"1.0\"?><xfdf xmlns=\"http://ns.adobe.com/xfdf/\"><annots></annots></xfdf>";

    #[test]
    fn a_windows_read_with_trailing_nuls_is_still_the_xfdf() {
        let mut bytes = XFDF.as_bytes().to_vec();
        bytes.extend([0, 0]);
        assert_eq!(xfdf_of(&bytes).as_deref(), Some(XFDF));
        assert_eq!(xfdf_of(b"just text"), None);
    }

    #[test]
    fn text_compares_without_line_end_or_trailing_differences() {
        assert_eq!(normal("a\r\nb\r\n\0"), "a\nb");
    }
}
