//! Why an attachment can't be cut: what its document still uses it for, in the person's language.

use pdfcraft_engine::{AttachmentClip, AttachmentUse, DocId};

use crate::{PdfCraftApp, i18n};

/// How many places a notice names before it only counts the rest.
const MAX_NAMED: usize = 3;

/// One place that uses an attached file.
fn place(used: &AttachmentUse) -> String {
    match used {
        AttachmentUse::Catalog => tl!("the document as a whole").to_string(),
        AttachmentUse::Page(n) => i18n::fmt(tl!("page {n}"), &[("n", &n.to_string())]),
        AttachmentUse::Annotation { page } => i18n::fmt(tl!("a comment or link on page {n}"), &[("n", &page.to_string())]),
        AttachmentUse::Attachment(key) => i18n::fmt(tl!("the attachment {name}"), &[("name", key)]),
        AttachmentUse::Other(n) => i18n::fmt(tl!("object {n}"), &[("n", &n.to_string())]),
    }
}

/// `uses` as a list: the first few places, then how many more.
fn places(uses: &[AttachmentUse]) -> String {
    let named = uses.iter().take(MAX_NAMED).map(place).collect::<Vec<_>>().join(", ");
    match uses.len().saturating_sub(MAX_NAMED) {
        0 => named,
        more => i18n::fmt(tl!("{places}, and {n} more"), &[("places", &named), ("n", &more.to_string())]),
    }
}

impl PdfCraftApp {
    /// Why the file of `clip`, filed under `key` in `doc`, can't be cut, or `None` when it can.
    pub(super) fn attachment_cut_refusal(&self, doc: DocId, key: &str, clip: &AttachmentClip) -> Option<String> {
        let name = clip.name.as_str();
        if clip.related_files {
            return Some(i18n::fmt(tl!("{name} has related files that a paste can't carry, so it wasn't cut. Copy it instead."), &[("name", name)]));
        }
        match self.session.attachment_uses(doc, key) {
            Some(Ok(uses)) if uses.is_empty() => None,
            Some(Ok(uses)) => Some(i18n::fmt(
                tl!("{name} is still used in this document ({places}), so it wasn't cut. Copy it instead."),
                &[("name", name), ("places", &places(&uses))],
            )),
            Some(Err(e)) => Some(i18n::fmt(tl!("{name} wasn't cut: {reason}. Copy it instead."), &[("name", name), ("reason", &e.to_string())])),
            None => Some(tl!("This document can't be read to copy an attachment.").to_string()),
        }
    }

    /// Why the original of a pasted cut has to stay in `doc`, or `None` when it can go: a use may
    /// have been added since the cut.
    pub(super) fn cut_original_stays(&self, doc: DocId, key: &str) -> Option<String> {
        match self.session.attachment_uses(doc, key) {
            Some(Ok(uses)) if uses.is_empty() => None,
            Some(Ok(uses)) => Some(i18n::fmt(
                tl!("The attachment was pasted, but its original stays because its document still uses it ({places})."),
                &[("places", &places(&uses))],
            )),
            Some(Err(_)) | None => Some(
                tl!("The attachment was pasted, but its original stays: PdfCraft could not check whether its document still uses it.").to_string(),
            ),
        }
    }
}
