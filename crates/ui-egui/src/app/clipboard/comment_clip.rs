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

/// The most pages a copy reads from the file when their text is not loaded; markups on further pages give their note only.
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

/// The readable text of copied comments, and whether page words were left out because the document forbids copying.
struct Readable {
    text: Option<String>,
    withheld: bool,
}

/// Reads the page text under text markups, from the view's layers or else from the file.
struct Words<'a> {
    view: &'a DocView,
    doc: &'a pdfcraft_engine::Document,
    read: HashMap<usize, Option<Arc<PageText>>>,
    renderer: Option<PageRenderer>,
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

    /// The words `a` covers; `None` when it is not a text markup, covers none or more than the reader takes.
    fn covered(&mut self, a: &Annotation) -> Option<String> {
        if markup(a) != CopyText::Ready {
            return None;
        }
        let page = self.doc.info.pages.get(a.page)?;
        let text = self.page_text(a.page)?;
        let words = text.mark_in_budget(&a.quads).then(|| text.text_in_quads(page, &a.quads))?;
        Some(words.trim().to_owned()).filter(|w| !w.is_empty())
    }
}

/// Per comment of `keys` in page order, the words a text markup covers (when the document allows copying) then its
/// note; the comments apart by a blank line. `None` when there is nothing to read.
fn readable(view: &DocView, doc: &pdfcraft_engine::Document, keys: &[(usize, usize)]) -> Readable {
    let mut keys = keys.to_vec();
    keys.sort_unstable();
    keys.dedup();
    let by_key: HashMap<(usize, usize), &Annotation> = doc.info.annotations.iter().map(|a| ((a.page, a.index), a)).collect();
    let allowed = doc.allows_copying();
    let mut words = Words { view, doc, read: HashMap::new(), renderer: None };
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
        if !parts.is_empty() {
            blocks.push(parts.join("\n"));
        }
    }
    Readable { text: (!blocks.is_empty()).then(|| blocks.join("\n\n")), withheld }
}

impl PdfCraftApp {
    /// The readable text for copying comments `keys` of tab `i`; says so when page words are left out because the
    /// document does not allow copying them.
    pub(super) fn comments_readable(&mut self, i: usize, keys: &[(usize, usize)]) -> Option<String> {
        let view = self.views.get(i)?;
        let doc = self.session.get(view.id)?;
        let Readable { text, withheld } = readable(view, doc, keys);
        if withheld {
            self.notify(copy_refused().to_string());
        }
        text
    }

    /// Puts copied comments on the system clipboard in one write: `readable` as text, and `xfdf` in PdfCraft's format.
    /// Without readable text nothing is written as text, so an older text can't be taken for newer than the comments;
    /// where the clipboard takes only text (the web) that is an empty text.
    pub(super) fn put_comments(&mut self, xfdf: &str, readable: Option<&str>) -> bool {
        let text = readable.or_else(|| (!self.clipboard.readable_any_time()).then_some(""));
        let mut flavors: Vec<Flavor> = text.map(Flavor::text).into_iter().collect();
        COMMENTS.register();
        flavors.push(COMMENTS.flavor(xfdf.as_bytes().to_vec()));
        self.put_flavors(&flavors)
    }

    /// The copied comments `text` (what Paste delivered or the clipboard holds as text, if any) stands for: the XFDF
    /// flavour of the system clipboard when it holds one and `text` is its text or absent, else, where the clipboard
    /// can't be read outside a paste (the web), the app's own copy when `text` is the readable text written with it.
    pub(super) fn own_comments(&mut self, text: Option<&str>) -> Option<String> {
        let text = text.map(normal).filter(|t| !t.is_empty());
        if !self.clipboard.readable_any_time() {
            let (clip, written) = (self.comment_clipboard.as_ref()?, self.comment_clip_text.as_deref()?);
            return (text.as_deref() == Some(written)).then(|| clip.xfdf.clone());
        }
        let xfdf = self.clipboard.read(&[comments_mime()]).ok().flatten().and_then(|flavor| xfdf_of(&flavor.data))?;
        let Some(text) = text else { return Some(xfdf) };
        let held = self.clipboard.read_text().ok().flatten().map(|held| normal(&held));
        (held.as_deref() == Some(text.as_str())).then_some(xfdf)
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
