//! Redaction marks (§12.5.6.23) on pages to scale. A mark whose `/QuadPoints`, `/Rect` or kept box can't
//! be moved in full would stay where the content was while the content moves away, so applying
//! it would remove the wrong area. Such a scaling is refused before anything is written.

use pdfcraft_cos::{Dict, Document, Object};

use super::{Placement, Plan, REDACT_KEEP_KEY, annotation_placement, pairs, rect};
use crate::OrganizeError;

/// Whether `o` is null, or names an object that is there and holds null. A reference to a missing
/// object isn't: the kept box it named is lost.
fn null(doc: &Document, o: &Object) -> bool {
    match o {
        Object::Null => true,
        Object::Ref(r) => doc.accepted_generations(r.num).contains(&r.generation) && matches!(doc.try_get(r.num).as_deref(), Ok(Object::Null)),
        _ => false,
    }
}

/// Whether every area `annot` marks moves with the page placed by `p`.
fn moves_in_full(doc: &Document, annot: &Dict, p: &Placement) -> bool {
    let Some(points) = annotation_placement(doc, annot, p) else { return false };
    let rect_moves = annot.get(b"Rect").is_none_or(|o| rect(doc, o).and_then(|r| points.rect(r)).is_some());
    let quads_move = annot.get(b"QuadPoints").is_none_or(|o| pairs(doc, o, &points).is_some());
    // A null kept box is none. One that stayed would no longer be the box its strips are around.
    let keep_moves = annot.get(REDACT_KEEP_KEY).is_none_or(|o| null(doc, o) || pairs(doc, o, &points).is_some());
    rect_moves && quads_move && keep_moves
}

/// Refuse when a redaction mark on a page to scale can't be moved with its content.
pub(super) fn check_redactions(doc: &Document, plans: &[Plan]) -> Result<(), OrganizeError> {
    for plan in plans {
        let page = doc.get(plan.page);
        let Some(annots) = page.as_dict().and_then(|d| d.get(b"Annots")).map(|o| doc.resolve(o)) else { continue };
        for item in annots.as_array().into_iter().flatten() {
            let annot = doc.resolve(item);
            let Some(annot) = annot.as_dict() else { continue };
            let redact = annot.get(b"Subtype").is_some_and(|t| doc.resolve(t).as_name() == Some(b"Redact"));
            if redact && !moves_in_full(doc, annot, &plan.placement) {
                return Err(OrganizeError::Invalid(format!(
                    "page {} has a redaction mark whose area can't be moved with the page: apply or redraw it first",
                    plan.index + 1
                )));
            }
        }
    }
    Ok(())
}
