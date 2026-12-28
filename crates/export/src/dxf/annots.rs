//! Counting the annotations a viewer would draw over a page, which the export leaves out.

use pdfcraft_cos::{Dict, Document, Object};

use super::layers::{Layers, Visibility};

/// Most annotations read from a page's `/Annots`.
const MAX_ANNOTS: usize = 100_000;
/// `/F` bits: Hidden (2) and NoView (6).
const HIDDEN: i64 = 1 << 1;
const NO_VIEW: i64 = 1 << 5;

/// What the page's `/Annots` hold that would show.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Annots {
    /// Annotations with a normal appearance (`/AP` `/N`), not a pop-up, neither Hidden nor
    /// NoView, and not in a switched-off layer.
    pub(crate) shown: usize,
    /// Annotation `/OC` entries that were malformed or past a cap, taken as shown.
    pub(crate) unreadable_visibility: usize,
}

pub(crate) fn count(doc: &Document, page: &Dict, layers: &Layers) -> Annots {
    let mut found = Annots::default();
    let list = page.get(b"Annots").map(|a| doc.resolve(a));
    let Some(list) = list.as_ref().and_then(|a| a.as_array()) else { return found };
    for entry in list.iter().take(MAX_ANNOTS) {
        let resolved = doc.resolve(entry);
        let Some(d) = resolved.as_dict() else { continue };
        let flags = d.get(b"F").map(|f| doc.resolve(f)).and_then(|f| f.as_f64()).map_or(0, |f| f as i64);
        let appears = d
            .get(b"AP")
            .map(|a| doc.resolve(a))
            .is_some_and(|a| a.as_dict().is_some_and(|ap| ap.get(b"N").is_some_and(|n| !matches!(&*doc.resolve(n), Object::Null))));
        if d.name(b"Subtype") == Some(b"Popup".as_slice()) || flags & (HIDDEN | NO_VIEW) != 0 || !appears {
            continue;
        }
        match d.get(b"OC").map(|oc| layers.visibility(doc, oc)) {
            Some(Visibility::Hidden) => {}
            Some(Visibility::Unreadable) => {
                found.unreadable_visibility += 1;
                found.shown += 1;
            }
            _ => found.shown += 1,
        }
    }
    found
}
