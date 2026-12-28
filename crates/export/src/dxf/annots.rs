//! Counting the annotations a viewer would draw over a page, which the export leaves out.

use pdfcraft_cos::{Dict, Document, Object};

use super::layers::{Layers, name};

/// Most annotations read from a page's `/Annots`.
const MAX_ANNOTS: usize = 100_000;
/// `/F` bits: Invisible (1), Hidden (2) and NoView (6).
const INVISIBLE: i64 = 1;
const HIDDEN: i64 = 1 << 1;
const NO_VIEW: i64 = 1 << 5;
/// The annotation types the standard defines; an Invisible one of any other type is not drawn.
const STANDARD: &[&[u8]] = &[
    b"Text",
    b"Link",
    b"FreeText",
    b"Line",
    b"Square",
    b"Circle",
    b"Polygon",
    b"PolyLine",
    b"Highlight",
    b"Underline",
    b"Squiggly",
    b"StrikeOut",
    b"Stamp",
    b"Caret",
    b"Ink",
    b"Popup",
    b"FileAttachment",
    b"Sound",
    b"Movie",
    b"Widget",
    b"Screen",
    b"PrinterMark",
    b"TrapNet",
    b"Watermark",
    b"3D",
    b"Redact",
    b"Projection",
    b"RichMedia",
];

/// What the page's `/Annots` hold that would show.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Annots {
    /// Annotations that show: see [`DxfOutcome::skipped_annotations`](super::DxfOutcome).
    pub(crate) shown: usize,
    /// Annotation `/OC` entries that were malformed or past a cap, taken as shown.
    pub(crate) unreadable_visibility: usize,
    /// `/Annots` held more than [`MAX_ANNOTS`] entries and the rest were not read.
    pub(crate) truncated: bool,
}

/// Whether the annotation has an appearance for its current state: `/AP` `/N` is a stream, or a
/// dictionary of states with a stream under the annotation's `/AS`.
fn has_appearance(doc: &Document, d: &Dict) -> bool {
    let ap = d.get(b"AP").map(|a| doc.resolve(a));
    let Some(ap) = ap.as_ref().and_then(|a| a.as_dict()) else { return false };
    let normal = ap.get(b"N").map(|n| doc.resolve(n));
    match normal.as_deref() {
        Some(Object::Stream(_)) => true,
        Some(Object::Dict(states)) => {
            let state = name(doc, d, b"AS");
            state.and_then(|s| states.get(&s)).is_some_and(|s| matches!(&*doc.resolve(s), Object::Stream(_)))
        }
        _ => false,
    }
}

/// A reply: `/IRT` names the annotation it answers and `/RT` is not Group.
fn is_reply(doc: &Document, d: &Dict) -> bool {
    d.get(b"IRT").is_some_and(|r| !matches!(&*doc.resolve(r), Object::Null)) && name(doc, d, b"RT").as_deref() != Some(b"Group".as_slice())
}

pub(crate) fn count(doc: &Document, page: &Dict, layers: &mut Layers) -> Annots {
    let mut found = Annots::default();
    let list = page.get(b"Annots").map(|a| doc.resolve(a));
    let Some(list) = list.as_ref().and_then(|a| a.as_array()) else { return found };
    found.truncated = list.len() > MAX_ANNOTS;
    for entry in list.iter().take(MAX_ANNOTS) {
        let resolved = doc.resolve(entry);
        let Some(d) = resolved.as_dict() else { continue };
        let flags = d.get(b"F").map(|f| doc.resolve(f)).and_then(|f| f.as_f64()).map_or(0, |f| f as i64);
        let subtype = name(doc, d, b"Subtype");
        let standard = subtype.as_deref().is_some_and(|s| STANDARD.contains(&s));
        if subtype.as_deref() == Some(b"Popup".as_slice())
            || flags & (HIDDEN | NO_VIEW) != 0
            || (flags & INVISIBLE != 0 && !standard)
            || is_reply(doc, d)
            || !has_appearance(doc, d)
        {
            continue;
        }
        let verdict = d.get(b"OC").map(|oc| layers.visibility(doc, oc));
        if verdict.is_some_and(|v| v.unreadable) {
            found.unreadable_visibility += 1;
        }
        if !verdict.is_some_and(|v| v.hidden) {
            found.shown += 1;
        }
    }
    found
}
