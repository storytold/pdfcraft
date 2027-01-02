//! Edit ▸ Copy, Cut and Paste of objects selected together in Edit a PDF (#5989).
//!
//! A copy ([`ObjectClip`]) holds what the objects draw and the resources that drawing names
//! ([`pdfcraft_edit::copy_objects`]), with a snapshot of the document they came from, so it can
//! be pasted into any open document, also after the original changes or closes. Within the same
//! document, while the objects it refers to are unchanged, a paste draws them again from the same
//! fonts and images; otherwise it first copies them over ([`pdfcraft_organize::import_value`]):
//! each once, through cycles, sharing what the target already holds, and within a size limit.

use std::sync::Arc;

use pdfcraft_cos::Object;

use crate::{DocId, Document, Edit, EditError, EditableObject, ObjectKind, ObjectTarget};

/// A removed text block: its rows, whether it is invisible, its rotation and glyph height.
type RemovedBlock = (Vec<(String, [f64; 4], Option<pdfcraft_edit::TextLine>)>, bool, f64, f64);

/// The most objects a paste copies into another document.
const MAX_IMPORT_OBJECTS: usize = 20_000;
/// The most stream data (fonts, images…) a paste copies into another document.
const MAX_IMPORT_BYTES: usize = 256 << 20;
/// How far each further paste onto the same page steps down and to the right, in points, as
/// pasted added content steps ([`pdfcraft_edit::added::PASTE_STEP`]).
const STEP: f64 = pdfcraft_edit::added::PASTE_STEP;

/// Objects copied from one page of a document.
#[derive(Clone)]
pub struct ObjectClip {
    copied: pdfcraft_edit::CopiedObjects,
    /// The document as it was when copied: what the copy's resources refer to.
    source: pdfcraft_cos::Document,
    /// The source document's viewer layer overrides when copied, so a graphic index names the
    /// same source graphic in every check after a layer visibility change.
    layers: Vec<(pdfcraft_cos::ObjRef, bool)>,
    doc: DocId,
    page: usize,
}

impl PartialEq for ObjectClip {
    fn eq(&self, other: &Self) -> bool {
        self.copied == other.copied
            && self.doc == other.doc
            && self.page == other.page
            && self.layers == other.layers
            && self.source.source_identity() == other.source.source_identity()
    }
}

impl std::fmt::Debug for ObjectClip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ObjectClip").field("doc", &self.doc).field("page", &self.page).field("objects", &self.copied.objects.len()).finish()
    }
}

impl ObjectClip {
    /// The objects as they were listed when copied ([`Document::editable_objects`]).
    pub fn objects(&self) -> &[EditableObject] {
        &self.copied.objects
    }

    /// The text of the copied paragraphs and text boxes, one per line.
    pub fn text(&self) -> String {
        self.copied.text()
    }

    /// The union of the objects' boxes, in the user space of the page they came from.
    pub fn rect(&self) -> [f64; 4] {
        self.copied.rect
    }

    /// The document and page the objects were copied from.
    pub fn source(&self) -> (DocId, usize) {
        (self.doc, self.page)
    }

    /// The source page's crop box, which clipped the copied artwork.
    pub fn source_crop(&self) -> [f64; 4] {
        self.copied.source_crop
    }
}

impl Document {
    /// Edit ▸ Copy of `targets` (references from one [`Document::editable_objects`] inventory of
    /// `page`). Refused when the document doesn't allow copying. Changes nothing.
    pub fn copy_objects(&self, page: usize, targets: &[ObjectTarget]) -> Result<ObjectClip, EditError> {
        self.check_copying()?;
        let editor = self.editor.as_ref().ok_or_else(|| EditError::ReadOnly("the document can't be read".into()))?;
        let layers: Vec<_> = self.info.layers.iter().map(|l| (pdfcraft_cos::ObjRef::new(l.id.0, l.id.1), l.visible)).collect();
        let copied = pdfcraft_edit::copy_objects_with_layers(&editor.cos, page, targets, &layers)?;
        Ok(ObjectClip { copied, source: editor.cos.clone(), layers, doc: self.id, page })
    }

    /// Where Paste puts `clip` on `page`: the user-space offset that moves it `steps` × 18 pt down
    /// and to the right as displayed, or, when that leaves nothing of it on the page's crop box,
    /// the offset that centres it there. Every copied vector graphic must meet the crop: an
    /// ordinary paste is refused when no recentered placement keeps all of them selectable.
    pub fn object_paste_offset(&self, page: usize, clip: &ObjectClip, steps: u32) -> Result<[f64; 2], String> {
        let step = STEP * f64::from(steps);
        let offset = self.object_move_offset(page, [step, step])?;
        let p = self.info.pages.get(page).ok_or("the page no longer exists")?;
        let crop = p.crop.map(f64::from);
        let graphics: Vec<&EditableObject> = clip.objects().iter().filter(|o| o.target.kind == ObjectKind::Graphic).collect();
        let visible = |rect: [f64; 4], offset: [f64; 2]| {
            let moved = [rect[0] + offset[0], rect[1] + offset[1], rect[2] + offset[0], rect[3] + offset[1]];
            let clipped = [moved[0].max(crop[0]), moved[1].max(crop[1]), moved[2].min(crop[2]), moved[3].min(crop[3])];
            clipped[2] > clipped[0] && clipped[3] > clipped[1]
        };
        let paints = (!graphics.is_empty()).then(|| pdfcraft_edit::GraphicPaints::new(&clip.source, clip.page, &clip.layers)).flatten();
        let placed = |offset| {
            if graphics.is_empty() {
                pdfcraft_edit::pasted_graphics_placement_loss(&[clip.rect()], offset, Some(crop)) == 0
            } else {
                graphics.iter().all(|g| {
                    let members = if g.visible_members.len() == g.members.len() { &g.visible_members } else { &g.members };
                    if members.iter().any(|member| !visible(*member, offset)) {
                        return false;
                    }
                    match paints.as_ref().map(|p| p.paints_in_rect(g.target.index, offset, crop)) {
                        Some(Ok(Some(painted))) => painted,
                        _ => visible(g.rect, offset),
                    }
                })
            }
        };
        if placed(offset) {
            return Ok(offset);
        }
        let r = clip.rect();
        let centre = |a: f64, b: f64| (a + b) / 2.0;
        let centred = [centre(crop[0], crop[2]) - centre(r[0], r[2]), centre(crop[1], crop[3]) - centre(r[1], r[3])];
        if placed(centred) {
            return Ok(centred);
        }
        Err("the copied vector graphics don't all fit on this page; paste them onto a larger page".into())
    }
}

/// The objects copied in an application or a script, and how many times each page has had them
/// pasted, which sets how far the next paste there steps ([`Document::object_paste_offset`]).
#[derive(Clone, Debug)]
pub struct ObjectClipboard {
    clip: Arc<ObjectClip>,
    pastes: Vec<(DocId, usize, u32)>,
}

impl ObjectClipboard {
    pub fn new(clip: ObjectClip) -> Self {
        ObjectClipboard { clip: Arc::new(clip), pastes: Vec::new() }
    }

    pub fn clip(&self) -> &ObjectClip {
        &self.clip
    }

    /// The edit that pastes the copy onto `page` of `doc`: where it was, or on the page it came
    /// from one step down and to the right (as Acrobat offsets a paste onto the same page), and
    /// one step further for each earlier paste onto that page.
    pub fn paste(&mut self, doc: &Document, page: usize) -> Result<Edit, String> {
        let at = self.pastes.iter().position(|(d, p, _)| *d == doc.id && *p == page);
        let earlier = at.and_then(|i| self.pastes.get(i)).map_or(0, |(_, _, n)| *n);
        let own = u32::from(self.clip.source() == (doc.id, page));
        let offset = doc.object_paste_offset(page, &self.clip, earlier.saturating_add(own))?;
        match at.and_then(|i| self.pastes.get_mut(i)) {
            Some(entry) => entry.2 = entry.2.saturating_add(1),
            None => self.pastes.push((doc.id, page, 1)),
        }
        Ok(Edit::PasteObjects { page, clip: Arc::clone(&self.clip), offset })
    }

    /// The edit that pastes the copy centred on the user-space point `at` of `page`. Uses the
    /// same paste count as [`Self::paste`] and keeps the copy's resources valid on `doc`.
    pub fn paste_at(&mut self, doc: &Document, page: usize, at: [f64; 2]) -> Result<Edit, String> {
        let r = self.clip.rect();
        let offset = [at[0] - (r[0] + r[2]) / 2.0, at[1] - (r[1] + r[3]) / 2.0];
        let position = self.pastes.iter().position(|(d, p, _)| *d == doc.id && *p == page);
        match position.and_then(|i| self.pastes.get_mut(i)) {
            Some(entry) => entry.2 = entry.2.saturating_add(1),
            None => self.pastes.push((doc.id, page, 1)),
        }
        Ok(Edit::PasteObjects { page, clip: Arc::clone(&self.clip), offset })
    }
}

impl Edit {
    /// The edit that deletes `targets` (indexes into one inventory of `page`) as one undo step:
    /// what Delete and Cut do to objects selected together. One object is deleted by its own
    /// edit, several by [`Edit::DeleteObjects`]; none is no edit.
    pub fn delete_objects(page: usize, mut targets: Vec<ObjectTarget>) -> Option<Edit> {
        targets.sort();
        targets.dedup();
        match targets.as_slice() {
            [] => None,
            [t] => Some(delete_one(page, *t)),
            _ => Some(Edit::DeleteObjects { page, objects: targets }),
        }
    }
}

fn delete_one(page: usize, t: ObjectTarget) -> Edit {
    use crate::ObjectKind;
    match t.kind {
        ObjectKind::Text => Edit::EditTextBlock { page, block: t.index, text: String::new(), style: crate::BlockStyle::default() },
        ObjectKind::Image => Edit::EditPageImage { page, index: t.index, change: crate::ImageEdit::Delete },
        ObjectKind::Graphic => Edit::DeletePageGraphic { page, index: t.index },
        ObjectKind::Added => Edit::DeleteContent { page, index: t.index },
    }
}

/// [`Edit::DeleteObjects`], each object by its own edit (`run`). A deletion renumbers what follows
/// it in its own inventory, so pictures go from the last to the first, and added content, which
/// the other inventories leave out, after them. Deleting a paragraph also removes a copy drawn
/// exactly over it (fake bold, a paste onto itself), which renumbers paragraphs before it too: so
/// each paragraph is found again by its text and box, and one already gone with another is done.
/// Deleting an added item removes every reference to its stream, which can take a sibling drawn
/// from the same stream before a later selected item: so each added item is found again by its
/// stream and content too, and one already gone with another is done.
pub(crate) fn delete(
    doc: &mut pdfcraft_cos::Document,
    page: usize,
    objects: &[ObjectTarget],
    mut run: impl FnMut(&mut pdfcraft_cos::Document, &Edit) -> Result<(), EditError>,
) -> Result<(), EditError> {
    use crate::ObjectKind;
    let mut targets = objects.to_vec();
    let mut seen = std::collections::HashSet::new();
    targets.retain(|target| seen.insert(*target));
    // Graphics go before text and images: removing the text from a shared scope can regroup its
    // paths, which would move the graphic index the selection still names.
    targets.sort_by_key(|t| (t.kind != ObjectKind::Graphic, t.kind == ObjectKind::Added, std::cmp::Reverse(t.index)));
    // Paragraph identities are captured before any deletion: removing a graphic can regroup the
    // text around it, so an index or box read afterwards may name another block.
    let blocks = pdfcraft_edit::text_blocks(doc, page)?;
    let lines = pdfcraft_edit::text_lines(doc, page)?;
    let mut keys = std::collections::BTreeMap::new();
    for t in targets.iter().filter(|t| t.kind == ObjectKind::Text) {
        let block = blocks.get(t.index).ok_or_else(|| {
            EditError::Edit(pdfcraft_edit::EditError::Invalid("a selected paragraph no longer exists; select the objects again".into()))
        })?;
        let key = crate::BlockKey::of(block);
        let candidates: Vec<usize> = blocks.iter().enumerate().filter(|(_, b)| key.matches(b)).map(|(i, _)| i).collect();
        let all_selected = !candidates.is_empty() && candidates.iter().all(|i| seen.contains(&ObjectTarget { kind: ObjectKind::Text, index: *i }));
        let unique = candidates.len() == 1 || all_selected;
        // Identical paragraphs drawn over one another, every one of them selected.
        let twins = all_selected && candidates.len() > 1;
        let mut rows: Vec<(String, [f64; 4], Option<pdfcraft_edit::TextLine>)> = block
            .rows
            .iter()
            .flatten()
            .filter_map(|line| lines.get(*line).map(|line| (line.text.trim().to_owned(), line.rect, Some(line.clone()))))
            .collect();
        if rows.is_empty() {
            rows.push((block.text.trim().to_owned(), block.rect, None));
        }
        keys.insert(t.index, (key, unique, twins, block.text.trim().to_owned(), rows, block.invisible, block.rotation, block.size));
    }
    // All graphics together in one rewrite, resolved against the original content before any
    // removal: deleting them one at a time lets regrouping move the next index.
    let graphics: Vec<usize> = targets.iter().filter(|t| t.kind == ObjectKind::Graphic).map(|t| t.index).collect();
    if !graphics.is_empty() {
        run(doc, &Edit::DeletePageGraphics { page, indexes: graphics })?;
    }
    let mut removed_keys = Vec::new();
    let mut removed_blocks: Vec<RemovedBlock> = Vec::new();
    let added_on = |doc: &pdfcraft_cos::Document| pdfcraft_edit::list_added(doc).into_iter().filter(|a| a.page == page).collect::<Vec<_>>();
    let added = if targets.iter().any(|t| t.kind == ObjectKind::Added) { added_on(doc) } else { Vec::new() };
    // How many items of each identity this deletion has removed itself, by the identity's first
    // position in `added`.
    let mut removed: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for t in targets.into_iter().filter(|t| t.kind != ObjectKind::Graphic) {
        let edit = match t.kind {
            ObjectKind::Text => {
                let (key, unique, twins, _text, rows, invisible, rotation, size) = keys.remove(&t.index).ok_or_else(|| {
                    EditError::Edit(pdfcraft_edit::EditError::Invalid("a selected paragraph no longer exists; select the objects again".into()))
                })?;
                let blocks = pdfcraft_edit::text_blocks(doc, page)?;
                let hint_matches = blocks.get(t.index).is_some_and(|b| key.matches(b));
                let matches: Vec<usize> = blocks.iter().enumerate().filter(|(_, b)| key.matches(b)).map(|(i, _)| i).collect();
                let block = if hint_matches {
                    Some(t.index)
                } else if matches.len() == 1 && unique {
                    Some(matches[0])
                } else if twins && matches.len() > 1 {
                    // Every twin the key named is selected: any left is one still to go, whichever
                    // number the earlier deletions shifted it to.
                    matches.last().copied()
                } else {
                    None
                };
                let Some(block) = block else {
                    // A paragraph drawn over another may already be gone with it, also when the
                    // other is offset by under a point (the same coincidence rule); a regrouped
                    // block or an ambiguous duplicate refuses the whole deletion.
                    let coincident = !rows.is_empty()
                        && rows.iter().all(|(row_text, row_rect, row_line)| {
                            removed_blocks.iter().any(|(removed_rows, removed_invisible, removed_rotation, glyph_height)| {
                                let area = |r: [f64; 4]| ((r[2] - r[0]) * (r[3] - r[1])).max(0.0);
                                let (sin, cos) = removed_rotation.to_radians().sin_cos();
                                let centre = |r: [f64; 4]| ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
                                removed_rows.iter().any(|(removed_text, removed_rect, removed_line)| {
                                    if removed_text.trim() != row_text.trim() && *removed_invisible == invisible {
                                        return false;
                                    }
                                    let ix = (removed_rect[2].min(row_rect[2]) - removed_rect[0].max(row_rect[0])).max(0.0);
                                    let iy = (removed_rect[3].min(row_rect[3]) - removed_rect[1].max(row_rect[1])).max(0.0);
                                    let small = area(*removed_rect).min(area(*row_rect));
                                    let on_baseline = match (removed_line, row_line) {
                                        (Some(removed_line), Some(row_line)) => row_line.on_same_baseline(removed_line),
                                        _ => {
                                            let ((ax, ay), (bx, by)) = (centre(*removed_rect), centre(*row_rect));
                                            let across = ((ax - bx) * -sin + (ay - by) * cos).abs();
                                            across < 0.3 * glyph_height.max(1.0)
                                        }
                                    };
                                    small > 0.0 && ix * iy / small > 0.5 && on_baseline
                                })
                            })
                        });
                    if matches.is_empty() && (removed_keys.contains(&key) || coincident) {
                        continue;
                    }
                    return Err(EditError::Edit(pdfcraft_edit::EditError::Invalid(
                        "a selected paragraph changed while deleting; nothing was deleted".into(),
                    )));
                };
                removed_blocks.push((rows, invisible, rotation, size));
                removed_keys.push(key);
                delete_one(page, ObjectTarget { kind: t.kind, index: block })
            }
            ObjectKind::Added => {
                let stale =
                    || EditError::Edit(pdfcraft_edit::EditError::Invalid("a selected item no longer exists; select the objects again".into()));
                let item = added.get(t.index).ok_or_else(stale)?;
                let first = added.iter().position(|a| a == item).unwrap_or(t.index);
                // Items with one identity are taken from the last to the first, so the selected one
                // keeps its rank among those this deletion hasn't removed.
                let rank = added[..t.index].iter().filter(|a| *a == item).count();
                let expected = added.iter().filter(|a| *a == item).count() - removed.get(&first).copied().unwrap_or(0);
                let now: Vec<usize> = added_on(doc).iter().enumerate().filter(|(_, a)| *a == item).map(|(i, _)| i).collect();
                if now.is_empty() {
                    // Gone with a sibling drawn from the same stream.
                    continue;
                }
                if now.len() != expected {
                    return Err(stale());
                }
                *removed.entry(first).or_default() += 1;
                delete_one(page, ObjectTarget { kind: t.kind, index: now[rank] })
            }
            // Graphics were deleted together above.
            ObjectKind::Graphic => continue,
            ObjectKind::Image => delete_one(page, t),
        };
        run(doc, &edit)?;
    }
    Ok(())
}

/// [`Edit::PasteObjects`]: the copy's resources as `doc` holds them, then the paste.
pub(crate) fn paste(
    doc: &mut pdfcraft_cos::Document,
    page: usize,
    clip: &ObjectClip,
    offset: [f64; 2],
    layers: &[(pdfcraft_cos::ObjRef, bool)],
) -> Result<(), EditError> {
    let resources = Object::Dict(clip.copied.resources.clone());
    let refused =
        |e: pdfcraft_organize::OrganizeError| EditError::Edit(pdfcraft_edit::EditError::Invalid(format!("the copied objects can't be pasted: {e}")));
    let used = pdfcraft_organize::reachable(&clip.source, &resources, MAX_IMPORT_OBJECTS, MAX_IMPORT_BYTES).map_err(refused)?;
    // Still the objects the copy was made from: the same document, and each of them unchanged.
    let same = doc.source_identity() == clip.source.source_identity()
        && used.iter().all(|r| {
            let (here, there) = (doc.get(*r), clip.source.get(*r));
            Arc::ptr_eq(&here, &there) || here == there
        });
    let resources = if same { resources } else { pdfcraft_organize::import_value(doc, &clip.source, &resources).map_err(refused)? };
    let Object::Dict(resources) = resources else {
        return Err(EditError::Edit(pdfcraft_edit::EditError::Invalid("the copied objects' resources could not be copied".into())));
    };
    let copied = pdfcraft_edit::CopiedObjects { resources, ..clip.copied.clone() };
    pdfcraft_edit::paste_objects_with_layers(doc, page, &copied, offset, layers)?;
    Ok(())
}

#[cfg(test)]
#[path = "object_clip_tests.rs"]
mod tests;
