//! pdfcraft-model — typed views over the PDF object graph (L2). See the README.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

/// Bounded parsing of time-picture values.
pub mod time_picture;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

mod mime;
pub use mime::mime_for_name;
pub mod encodings;

/// Attributes a page inherits from its ancestors (ISO 32000-2 §7.7.3.4).
pub const INHERITABLE: [&[u8]; 4] = [b"Resources", b"MediaBox", b"CropBox", b"Rotate"];

/// The largest `/UserUnit` honoured, as in Acrobat (a larger value counts as this one).
pub const MAX_USER_UNIT: f64 = 75_000.0;

/// A leaf page and its effective (inherited) attributes.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub obj: ObjRef,
    /// The page dictionary with inherited attributes filled in.
    pub dict: Dict,
}

/// The side, in points, at or below which a `/MediaBox` or clipped `/CropBox` has no area and
/// falls back (the renderer's `is_nearly_zero`, 1/4096).
const MIN_BOX_SIDE: f64 = 1.0 / 4096.0;

/// Normalized `[x0, y0, x1, y1]` of a page box when its first four entries form a finite, positive rectangle.
///
/// Origin and size are unscaled; overflowing widths are returned so [`Page::crop`] can clip them
/// to the media box.
fn box_coords(doc: &Document, o: Option<&Object>) -> Option<[f64; 4]> {
    let o = doc.resolve(o?);
    let [a, b, c, d, ..] = o.as_array()?.as_slice() else { return None };
    let coords = [doc.resolve(a).as_f64()?, doc.resolve(b).as_f64()?, doc.resolve(c).as_f64()?, doc.resolve(d).as_f64()?];
    if !coords.iter().all(|x| x.is_finite()) {
        return None;
    }
    let r = [coords[0].min(coords[2]), coords[1].min(coords[3]), coords[0].max(coords[2]), coords[1].max(coords[3])];
    let (w, h) = (r[2] - r[0], r[3] - r[1]);
    (w > 0.0 && h > 0.0).then_some(r)
}

/// Like [`box_coords`], also rejecting boxes whose span overflows when scaled by [`MAX_USER_UNIT`].
fn rect(doc: &Document, o: Option<&Object>) -> Option<[f64; 4]> {
    let r = box_coords(doc, o)?;
    let (w, h) = (r[2] - r[0], r[3] - r[1]);
    ((w * MAX_USER_UNIT).is_finite() && (h * MAX_USER_UNIT).is_finite()).then_some(r)
}

impl Page {
    /// The visible region (crop box clipped to the media box), in user space. A page with no
    /// `/MediaBox`, or one without area (a side of at most 1/4096 pt, as the renderer measures
    /// it), is US Letter, as the renderer and inspector size it.
    pub fn crop(&self, doc: &Document) -> [f64; 4] {
        let media = self.media(doc);
        self.clipped(doc, b"CropBox", media).unwrap_or(media)
    }

    /// The media box as the renderer reads it, normalized; US Letter when it is missing, not
    /// four finite numbers, without area (a side of at most 1/4096 pt) or too large to scale.
    pub fn media(&self, doc: &Document) -> [f64; 4] {
        rect(doc, self.dict.get(b"MediaBox")).filter(|m| m[2] - m[0] > MIN_BOX_SIDE && m[3] - m[1] > MIN_BOX_SIDE).unwrap_or([0.0, 0.0, 612.0, 792.0])
    }

    /// The page's bleed, trim or art box (`key`: `BleedBox`, `TrimBox` or `ArtBox`; not
    /// inherited) as a reader takes it (ISO 32000-2 §14.11.2.1): normalized and clipped to the
    /// media box, like [`Self::crop`]. The crop box when the page has none, or when it is
    /// malformed or keeps no area inside the media box.
    pub fn boundary_box(&self, doc: &Document, key: &[u8]) -> [f64; 4] {
        self.clipped(doc, key, self.media(doc)).unwrap_or_else(|| self.crop(doc))
    }

    /// Box `key` normalized and clipped to `media`, when that leaves it some area.
    fn clipped(&self, doc: &Document, key: &[u8], media: [f64; 4]) -> Option<[f64; 4]> {
        let c = box_coords(doc, self.dict.get(key))?;
        let r = [c[0].max(media[0]), c[1].max(media[1]), c[2].min(media[2]), c[3].min(media[3])];
        (r[2] - r[0] > MIN_BOX_SIDE && r[3] - r[1] > MIN_BOX_SIDE).then_some(r)
    }

    /// Clockwise rotation when displayed: 0, 90, 180 or 270. A `/Rotate` that isn't a multiple
    /// of 90 (ISO 32000-2 §7.7.3.3 requires one) counts as 0, as the renderer draws that page.
    pub fn rotation(&self, doc: &Document) -> i64 {
        let r = self.dict.get(b"Rotate").and_then(|o| doc.resolve(o).as_int()).unwrap_or(0).rem_euclid(360);
        if r % 90 == 0 { r } else { 0 }
    }

    /// The size of the page's user-space unit in points (`/UserUnit`; it isn't inherited), read
    /// as Acrobat reads it: a number from 1 up, at most [`MAX_USER_UNIT`]; anything else is 1.
    pub fn user_unit(&self, doc: &Document) -> f64 {
        self.dict.get(b"UserUnit").and_then(|o| doc.resolve(o).as_f64()).filter(|u| *u >= 1.0).map_or(1.0, |u| u.min(MAX_USER_UNIT))
    }

    /// The displayed size (width, height) in points, after `/UserUnit` and `/Rotate`.
    pub fn display_size(&self, doc: &Document) -> (f64, f64) {
        let c = self.crop(doc);
        let u = self.user_unit(doc);
        let (w, h) = ((c[2] - c[0]) * u, (c[3] - c[1]) * u);
        if self.rotation(doc) % 180 == 0 { (w, h) } else { (h, w) }
    }

    /// The matrix `[a b c d e f]` from display space (points, origin at the bottom-left of the
    /// page as shown, y up, after `/UserUnit` and `/Rotate`) to user space.
    pub fn view_matrix(&self, doc: &Document) -> [f64; 6] {
        let m = view_matrix_for(self.rotation(doc), self.crop(doc));
        let u = self.user_unit(doc);
        if u == 1.0 { m } else { [m[0] / u, m[1] / u, m[2] / u, m[3] / u, m[4], m[5]] }
    }
}

/// [`Page::view_matrix`] for a region `crop` (`[x0, y0, x1, y1]`) shown turned clockwise by
/// `rotation` (0, 90, 180 or 270): the matrix from the turned region's own display space
/// (origin at its bottom-left, y up) to the region's space. For a rectangle in user space it
/// puts an upright picture into that rectangle as the page displays it.
pub fn view_matrix_for(rotation: i64, crop: [f64; 4]) -> [f64; 6] {
    let [x0, y0, x1, y1] = crop;
    match rotation {
        90 => [0.0, 1.0, -1.0, 0.0, x1, y0],
        180 => [-1.0, 0.0, 0.0, -1.0, x1, y1],
        270 => [0.0, -1.0, 1.0, 0.0, x0, y1],
        _ => [1.0, 0.0, 0.0, 1.0, x0, y0],
    }
}

/// Leaf pages in document order, with inherited attributes resolved. Cycles and absurdly deep
/// trees are cut off rather than followed, as is a tree whose inherited values would take more
/// than [`MAX_INHERITED_COPIES`] bytes to copy into its leaves.
pub fn pages(doc: &Document) -> Vec<Page> {
    PageTree::new(doc).collect()
}

/// Leaf page `index` (0-based), walking the page tree only as far as it.
pub fn page_at(doc: &Document, index: usize) -> Option<Page> {
    PageTree::new(doc).nth(index)
}

/// Approximate bytes of inherited values copied into leaf dictionaries by one page walk.
pub const MAX_INHERITED_COPIES: usize = 1 << 30;

/// Approximate heap bytes of `o`: one [`Object`] per node plus string, name and key bytes.
/// Values nested deeper than the parser allows weigh as too large.
fn weight(o: &Object, depth: usize) -> usize {
    if depth > 256 {
        return usize::MAX;
    }
    let own = std::mem::size_of::<Object>();
    match o {
        Object::String(s) => own.saturating_add(s.bytes.len()),
        Object::Name(n) => own.saturating_add(n.len()),
        Object::Array(a) => a.iter().fold(own, |n, v| n.saturating_add(weight(v, depth + 1))),
        Object::Dict(d) => d.iter().fold(own, |n, (k, v)| n.saturating_add(k.len()).saturating_add(weight(v, depth + 1))),
        Object::Stream(s) => s.dict.iter().fold(own, |n, (k, v)| n.saturating_add(k.len()).saturating_add(weight(v, depth + 1))),
        _ => own,
    }
}

// Retain the owner of each inherited value rather than deep-cloning direct Resources on
// every edge. Only the final Page dictionaries need owned copies of those values. Each owner
// carries the value's weight, measured once where the value is declared.
type Inherited = [Option<(std::sync::Arc<Object>, usize)>; 4];

struct Children {
    owner: std::sync::Arc<Object>,
    next: usize,
    inherited: Inherited,
}

impl Children {
    fn kids(&self) -> Option<&Vec<Object>> {
        match &*self.owner {
            Object::Dict(d) => d.get(b"Kids")?.as_array(),
            other => other.as_array(),
        }
    }
}

struct PageTree<'a> {
    doc: &'a Document,
    seen: std::collections::HashSet<ObjRef>,
    // One cursor per ancestor, never one entry per child. This also preserves the first
    // depth-first occurrence's attributes when malformed trees share a child.
    pending: Vec<Children>,
    // Weight left for copying inherited values into leaves. A large direct value on an
    // ancestor of many leaves would otherwise be copied once per leaf.
    budget: usize,
}

impl<'a> PageTree<'a> {
    fn new(doc: &'a Document) -> Self {
        Self::with_budget(doc, MAX_INHERITED_COPIES)
    }

    fn with_budget(doc: &'a Document, budget: usize) -> Self {
        let top = doc.root().and_then(|r| doc.get(r).as_dict().and_then(|d| d.reference(b"Pages")));
        let pending = top
            .into_iter()
            .map(|r| Children { owner: std::sync::Arc::new(Object::Array(vec![Object::Ref(r)])), next: 0, inherited: Default::default() })
            .collect();
        Self { doc, seen: Default::default(), pending, budget }
    }
}

impl Iterator for PageTree<'_> {
    type Item = Page;

    fn next(&mut self) -> Option<Page> {
        while let Some(parent) = self.pending.last_mut() {
            let Some(child) = parent.kids().and_then(|kids| kids.get(parent.next)) else {
                self.pending.pop();
                continue;
            };
            let node = child.as_ref();
            // A successful get means next is strictly below the allocated array length.
            parent.next += 1;
            let Some(node) = node else { continue };
            if self.seen.len() >= 1_000_000 {
                self.pending.clear();
                return None;
            }
            if !self.seen.insert(node) {
                continue;
            }
            let obj = self.doc.get(node);
            let Some(d) = obj.as_dict() else { continue };
            let mut inherited = parent.inherited.clone();
            for (key, owner) in INHERITABLE.iter().zip(&mut inherited) {
                if let Some(value) = d.get(key)
                    && !matches!(&*self.doc.resolve(value), Object::Null)
                {
                    *owner = Some((obj.clone(), weight(value, 0)));
                }
            }
            let is_pages = d.name(b"Type") == Some(b"Pages") || (d.contains(b"Kids") && d.name(b"Type") != Some(b"Page"));
            if is_pages {
                let owner = match d.get(b"Kids") {
                    Some(Object::Ref(r)) => self.doc.get(*r),
                    Some(Object::Array(_)) => obj.clone(),
                    _ => continue,
                };
                self.pending.push(Children { owner, next: 0, inherited });
            } else {
                let mut dict = d.clone();
                for (key, owner) in INHERITABLE.iter().zip(&inherited) {
                    if dict.get(key).is_none_or(|v| matches!(&*self.doc.resolve(v), Object::Null))
                        && let Some((owner, weight)) = owner
                        && let Some(value) = owner.as_dict().and_then(|d| d.get(key))
                        && !matches!(&*self.doc.resolve(value), Object::Null)
                    {
                        // Past the budget the walk is cut off, like a tree too large to follow.
                        let Some(left) = self.budget.checked_sub(*weight) else {
                            self.pending.clear();
                            return None;
                        };
                        self.budget = left;
                        dict.set(key.to_vec(), value.clone());
                    }
                }
                return Some(Page { obj: node, dict });
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn doc(rotate: i64) -> Document {
        doc_with(rotate, "", "")
    }

    /// `pages` and `page` add entries to the page tree node and to the page.
    fn doc_with(rotate: i64, pages: &str, page: &str) -> Document {
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            format!("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800] /Rotate {rotate} /Resources << /Font << >> >> {pages} >>"),
            format!("<< /Type /Page /Parent 2 0 R /CropBox [10 20 210 320] {page} >>"),
        ];
        doc_from(&objs)
    }

    /// A document whose objects 1, 2, … are `objs`, object 1 its catalog.
    fn doc_from(objs: &[String]) -> Document {
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let x = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offs {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
        Document::open(Arc::new(out)).unwrap()
    }

    /// A page with no `/MediaBox`, its own or inherited, is US Letter, the size the renderer
    /// and the inspector use too (hayro-syntax patch 44; ISO 32000-2 Table 31 gives no default).
    #[test]
    fn a_page_without_a_media_box_is_letter() {
        let d = doc_from(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R >>".to_string(),
        ]);
        let p = &pages(&d)[0];
        assert_eq!(p.crop(&d), [0.0, 0.0, 612.0, 792.0]);
        assert_eq!(p.display_size(&d), (612.0, 792.0));
    }

    /// A page without a `/MediaBox` of its own inherits its `/Pages` parent's (ISO 32000-2
    /// §7.7.3.4): only a box neither has falls back to US Letter.
    #[test]
    fn a_page_inherits_its_parents_media_box_before_falling_back_to_letter() {
        let d = doc_from(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >>".to_string(),
            "<< /Type /Page /Parent 2 0 R >>".to_string(),
        ]);
        let p = &pages(&d)[0];
        assert_eq!(p.crop(&d), [0.0, 0.0, 300.0, 400.0]);
        assert_eq!(p.display_size(&d), (300.0, 400.0));
    }

    /// An explicit null entry is equivalent to omitting the entry (ISO 32000-2 §7.3.9), so a leaf
    /// inherits its parent's boxes, rotation and resources through null entries instead of falling
    /// back to US Letter, upright, with no resources.
    #[test]
    fn a_leafs_null_page_attributes_inherit_from_its_parent() {
        let d = doc_from(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] /Rotate 90 /Resources << /Font << /F1 4 0 R >> >> >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox null /Rotate null /Resources null >>".to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ]);
        let p = &pages(&d)[0];
        assert_eq!(p.crop(&d), [0.0, 0.0, 300.0, 400.0]);
        assert_eq!(p.rotation(&d), 90);
        assert_eq!(p.display_size(&d), (400.0, 300.0));
        let resources = d.resolve(p.dict.get(b"Resources").unwrap());
        let font = resources.as_dict().unwrap().get(b"Font").unwrap();
        assert!(d.resolve(font).as_dict().unwrap().contains(b"F1"));
    }

    /// A `null` on an intermediate `/Pages` node does not shadow a grandparent's attribute.
    #[test]
    fn an_intermediate_null_page_attribute_does_not_shadow_a_grandparent() {
        let d = doc_from(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [100 200 400 600] /Rotate 180 >>".to_string(),
            "<< /Type /Pages /Parent 2 0 R /Kids [4 0 R] /Count 1 /MediaBox null /Rotate null >>".to_string(),
            "<< /Type /Page /Parent 3 0 R >>".to_string(),
        ]);
        let p = &pages(&d)[0];
        assert_eq!(p.crop(&d), [100.0, 200.0, 400.0, 600.0]);
        assert_eq!(p.rotation(&d), 180);
        assert_eq!(p.display_size(&d), (300.0, 400.0));
        assert_eq!(p.view_matrix(&d), view_matrix_for(180, [100.0, 200.0, 400.0, 600.0]));
    }

    /// A leaf with `/CropBox null` inherits its parent's crop box.
    #[test]
    fn a_leaf_with_a_null_crop_box_inherits_its_parents() {
        let d = doc_from(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800] /CropBox [20 30 220 330] >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /CropBox null >>".to_string(),
        ]);
        let p = &pages(&d)[0];
        assert_eq!(p.crop(&d), [20.0, 30.0, 220.0, 330.0]);
    }

    /// A non-null attribute on the leaf still wins over an inherited one.
    #[test]
    fn a_leafs_non_null_attribute_wins_over_an_inherited_one() {
        let d = doc_from(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] /Rotate 90 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /Rotate 180 >>".to_string(),
        ]);
        let p = &pages(&d)[0];
        assert_eq!(p.rotation(&d), 180);
        assert_eq!(p.crop(&d), [0.0, 0.0, 300.0, 400.0]);
    }

    /// An indirect reference resolving to null is treated as absent too.
    #[test]
    fn an_indirect_null_page_attribute_is_ignored_when_inheriting() {
        let mut d = doc_from(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] /Rotate 90 /CropBox [10 20 210 320] /Resources << /Font << /F1 4 0 R >> >> >>".to_string(),
            "<< /Type /Page /Parent 2 0 R >>".to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ]);
        let null = d.add(Object::Null);
        let leaf = ObjRef { num: 3, generation: 0 };
        d.update_dict(leaf, |dict| {
            for key in [b"MediaBox".as_slice(), b"Rotate", b"CropBox", b"Resources"] {
                dict.set(key.to_vec(), Object::Ref(null));
            }
        })
        .unwrap();
        let p = &pages(&d)[0];
        assert_eq!(p.crop(&d), [10.0, 20.0, 210.0, 320.0]);
        assert_eq!(p.rotation(&d), 90);
        let resources = d.resolve(p.dict.get(b"Resources").unwrap());
        assert!(resources.as_dict().unwrap().contains(b"Font"));
    }

    /// The box can come from further up: a grandparent `/Pages` node's `/MediaBox`, through a
    /// `/Pages` node without one, with its origin away from 0 0 kept in the crop and view matrix.
    #[test]
    fn a_page_inherits_a_grandparents_media_box_with_its_origin() {
        let d = doc_from(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [100 200 400 600] >>".to_string(),
            "<< /Type /Pages /Parent 2 0 R /Kids [4 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 3 0 R >>".to_string(),
        ]);
        let p = &pages(&d)[0];
        assert_eq!(p.crop(&d), [100.0, 200.0, 400.0, 600.0]);
        assert_eq!(p.display_size(&d), (300.0, 400.0));
        assert_eq!(p.view_matrix(&d), view_matrix_for(0, [100.0, 200.0, 400.0, 600.0]));
        assert_ne!(p.view_matrix(&d), view_matrix_for(0, [0.0, 0.0, 300.0, 400.0]), "the origin is kept");
    }

    /// The nearest ancestor's `/MediaBox` wins over the root's, origin and all: the crop and the view matrix come from
    /// the intermediate `/Pages` node's box.
    #[test]
    fn a_page_takes_its_nearest_ancestors_media_box_and_origin() {
        let d = doc_from(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>".to_string(),
            "<< /Type /Pages /Parent 2 0 R /Kids [4 0 R] /Count 1 /MediaBox [100 200 400 600] >>".to_string(),
            "<< /Type /Page /Parent 3 0 R >>".to_string(),
        ]);
        let p = &pages(&d)[0];
        assert_eq!(p.crop(&d), [100.0, 200.0, 400.0, 600.0]);
        assert_eq!(p.view_matrix(&d), view_matrix_for(0, [100.0, 200.0, 400.0, 600.0]));
    }

    /// An intermediate `/Pages` node's `/MediaBox` without area is the inherited one, so the page is US Letter, not
    /// its grandparent's box.
    #[test]
    fn a_nearest_media_box_without_area_gives_letter_not_a_further_ancestors() {
        let d = doc_from(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >>".to_string(),
            "<< /Type /Pages /Parent 2 0 R /Kids [4 0 R] /Count 1 /MediaBox [0 0 0 0] >>".to_string(),
            "<< /Type /Page /Parent 3 0 R >>".to_string(),
        ]);
        let p = &pages(&d)[0];
        assert_eq!(p.crop(&d), [0.0, 0.0, 612.0, 792.0]);
    }

    /// A `/MediaBox` without area (`[0 0 0 0]`) is US Letter too, as the renderer draws it.
    #[test]
    fn a_page_whose_media_box_has_no_area_is_letter() {
        let d = doc_from(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 0 0] >>".to_string(),
        ]);
        let p = &pages(&d)[0];
        assert_eq!(p.crop(&d), [0.0, 0.0, 612.0, 792.0]);
        assert_eq!(p.display_size(&d), (612.0, 792.0));
    }

    #[test]
    fn inherited_copies_stop_at_a_budget() {
        let mut d = doc(0);
        let root = ObjRef { num: 2, generation: 0 };
        let leaf = d.get(ObjRef { num: 3, generation: 0 }).as_dict().unwrap().clone();
        let kids: Vec<_> = (0..200).map(|_| Object::Ref(d.add(leaf.clone()))).collect();
        let mut resources = Dict::new();
        resources.set(b"Payload".to_vec(), Object::Array(vec![Object::Int(42); 8192]));
        let resources = Object::Dict(resources);
        let each = weight(&resources, 0);
        d.update_dict(root, |dict| {
            dict.set(b"Kids".to_vec(), Object::Array(kids));
            dict.set(b"Resources".to_vec(), resources);
        })
        .unwrap();
        let budget = 1 << 20;
        let pages: Vec<Page> = PageTree::with_budget(&d, budget).collect();
        let copied: usize = pages.iter().filter_map(|p| p.dict.get(b"Resources")).map(|r| weight(r, 0)).sum();
        assert!(copied <= budget, "{copied} bytes of inherited values copied into {} pages", pages.len());
        assert_eq!(pages.len(), budget / each);
        assert_eq!(super::pages(&d).len(), 200);
    }

    #[test]
    fn repeated_children_do_not_queue_resource_copies() {
        let mut d = doc(0);
        let root = ObjRef { num: 2, generation: 0 };
        let leaf = ObjRef { num: 3, generation: 0 };
        d.update_dict(root, |dict| {
            // Modest fixture: the assertion measures retained work, not an OOM or timing.
            dict.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(leaf); 128]));
            let mut resources = Dict::new();
            resources.set(b"Payload".to_vec(), Object::Array(vec![Object::Int(42); 1024]));
            dict.set(b"Resources".to_vec(), Object::Dict(resources));
        })
        .unwrap();
        let mut walk = PageTree::new(&d);
        let p = walk.next().unwrap();
        assert_eq!(p.obj, leaf);
        assert_eq!(p.dict.get(b"Resources").unwrap().as_dict().unwrap().get(b"Payload").unwrap().as_array().unwrap().len(), 1024);
        assert!(walk.pending.len() <= 2, "duplicate edges retained {} pending entries", walk.pending.len());
        assert!(walk.next().is_none());
    }

    #[test]
    fn shared_children_keep_depth_first_order_and_nearest_attributes() {
        let mut d = doc(0);
        let root = ObjRef { num: 2, generation: 0 };
        let leaf = ObjRef { num: 3, generation: 0 };
        let mut second = d.get(leaf).as_dict().unwrap().clone();
        second.set(b"Rotate".to_vec(), Object::Int(180));
        let second = d.add(second);
        let mut branch = Dict::new();
        branch.set(b"Type".to_vec(), Object::name("Pages"));
        branch.set(b"Rotate".to_vec(), Object::Int(90));
        // A cycle, a shared child, an invalid entry, and an indirect Kids array.
        let kids = d.add(Object::Array(vec![Object::Ref(root), Object::Null, Object::Ref(leaf), Object::Ref(second)]));
        branch.set(b"Kids".to_vec(), Object::Ref(kids));
        let branch = d.add(branch);
        d.update_dict(root, |dict| {
            dict.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(branch), Object::Ref(leaf), Object::Ref(second)]));
        })
        .unwrap();
        let pages = pages(&d);
        assert_eq!(pages.iter().map(|p| p.obj).collect::<Vec<_>>(), vec![leaf, second]);
        assert_eq!(pages[0].rotation(&d), 90, "first depth-first occurrence supplies inheritance");
        assert_eq!(pages[1].rotation(&d), 180, "a leaf's own attribute wins");
        assert!(pages.iter().all(|p| p.dict.contains(b"Resources")));
    }

    #[test]
    fn wide_page_tree_retains_only_ancestor_cursors() {
        let mut d = doc(0);
        let root = ObjRef { num: 2, generation: 0 };
        let leaf = d.get(ObjRef { num: 3, generation: 0 }).as_dict().unwrap().clone();
        let kids: Vec<Object> = (0..64).map(|_| Object::Ref(d.add(leaf.clone()))).collect();
        d.update_dict(root, |dict| dict.set(b"Kids".to_vec(), Object::Array(kids.clone()))).unwrap();
        let mut walk = PageTree::new(&d);
        for kid in kids {
            assert_eq!(walk.next().unwrap().obj, kid.as_ref().unwrap());
            assert!(walk.pending.len() <= 2);
        }
        assert!(walk.next().is_none());
    }

    fn apply(m: [f64; 6], x: f64, y: f64) -> [f64; 2] {
        [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]]
    }

    #[test]
    fn inherited_attributes_and_display_geometry() {
        for rotate in [0, 90, 180, 270, 450] {
            let d = doc(rotate);
            let p = &pages(&d)[0];
            assert!(p.dict.contains(b"Resources") && p.dict.contains(b"MediaBox"));
            assert_eq!(p.crop(&d), [10.0, 20.0, 210.0, 320.0]);
            let (w, h) = p.display_size(&d);
            let m = p.view_matrix(&d);
            // The displayed page's corners map onto the crop box's corners.
            let corners: Vec<[f64; 2]> = [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)].iter().map(|(x, y)| apply(m, *x, *y)).collect();
            for c in &corners {
                assert!([10.0, 210.0].contains(&c[0]) && [20.0, 320.0].contains(&c[1]), "{rotate}: {c:?}");
            }
            // The displayed top-left corner is where a reader sees it.
            let tl = apply(m, 0.0, h);
            let expect = match rotate % 360 {
                0 => [10.0, 320.0],
                90 => [10.0, 20.0],
                180 => [210.0, 20.0],
                _ => [210.0, 320.0],
            };
            assert_eq!(tl, expect, "rotation {rotate}");
        }
    }

    /// A `/Rotate` that isn't a quarter turn counts as 0, as the renderer draws the page
    /// upright, so display space matches what's on screen.
    #[test]
    fn rotate_off_a_quarter_turn_counts_as_upright() {
        for rotate in [135, 30, -45, 359] {
            let d = doc(rotate);
            let p = &pages(&d)[0];
            assert_eq!(p.rotation(&d), 0, "{rotate}");
            assert_eq!(p.display_size(&d), (200.0, 300.0), "{rotate}");
            assert_eq!(p.view_matrix(&d), [1.0, 0.0, 0.0, 1.0, 10.0, 20.0], "{rotate}");
        }
        let d = doc(-90);
        assert_eq!(pages(&d)[0].rotation(&d), 270);
    }

    /// Display space is in points: `/UserUnit 2` doubles it. As in Acrobat, the value isn't
    /// inherited, values below 1 or not numbers count as 1, and values over 75,000 as 75,000.
    #[test]
    fn user_unit_scales_display_space() {
        for rotate in [0, 90, 180, 270] {
            let d = doc_with(rotate, "", "/UserUnit 2");
            let p = &pages(&d)[0];
            let (w, h) = p.display_size(&d);
            assert_eq!((w, h), if rotate % 180 == 0 { (400.0, 600.0) } else { (600.0, 400.0) }, "{rotate}");
            let plain = doc(rotate);
            let unscaled = pages(&plain)[0].view_matrix(&plain);
            for (x, y) in [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h), (37.0, 81.0)] {
                assert_eq!(apply(p.view_matrix(&d), x, y), apply(unscaled, x / 2.0, y / 2.0), "{rotate}: ({x}, {y})");
            }
        }
        for (pages_attrs, page_attrs, unit) in [
            ("/UserUnit 2", "", 1.0),
            ("", "/UserUnit 1.5", 1.5),
            ("", "/UserUnit 0.5", 1.0),
            ("", "/UserUnit 0", 1.0),
            ("", "/UserUnit -2", 1.0),
            ("", "/UserUnit /Two", 1.0),
            ("", "/UserUnit 100000", MAX_USER_UNIT),
        ] {
            let d = doc_with(0, pages_attrs, page_attrs);
            assert_eq!(pages(&d)[0].user_unit(&d), unit, "{pages_attrs} {page_attrs}");
        }
    }

    #[test]
    fn degenerate_or_malformed_boxes_fall_back() {
        for bad_media in ["[0 0 0 792]", "[10 10 100 10]", "[10 10 10 10]", "[0 0 /Bad 400 500]"] {
            let d = doc_with(0, &format!("/MediaBox {bad_media}"), "/CropBox null");
            let p = &pages(&d)[0];
            assert_eq!(p.crop(&d), [0.0, 0.0, 612.0, 792.0], "{bad_media}");
            assert_eq!(p.display_size(&d), (612.0, 792.0), "{bad_media}");
        }
        // Rejected /CropBox falls back to /MediaBox ([0 0 600 800] from doc_with).
        for bad_crop in ["[0 0 0 800]", "[0 0 /Bad 400 500]"] {
            let d = doc_with(0, "", &format!("/CropBox {bad_crop}"));
            assert_eq!(pages(&d)[0].crop(&d), [0.0, 0.0, 600.0, 800.0], "{bad_crop}");
        }
        // Reversed coordinates are normalized, and four valid leading coordinates with trailing
        // entries match the renderer's crop bounds.
        let reversed = doc_with(0, "", "/CropBox [300 400 10 20]");
        assert_eq!(pages(&reversed)[0].crop(&reversed), [10.0, 20.0, 300.0, 400.0]);
        let trailing = doc_with(0, "", "/CropBox [0 0 300 792 /Extra]");
        assert_eq!(pages(&trailing)[0].crop(&trailing), [0.0, 0.0, 300.0, 792.0]);
        // An overflowing /CropBox still intersects a normal /MediaBox; the visible region is that
        // intersection, not the full media box (hidden-text cleanup uses this crop), unless the
        // clipped intersection is a sliver at or below MIN_BOX_SIDE, matching the renderer.
        let overflow = doc_with(0, "/MediaBox [0 0 600 800]", "/CropBox [-1e308 0 1e308 792]");
        assert_eq!(pages(&overflow)[0].crop(&overflow), [0.0, 0.0, 600.0, 792.0]);
        for sliver in ["/CropBox [-1e308 0 1e308 0.0001]", "/CropBox [-1e308 0 0.0001 800]"] {
            let d = doc_with(0, "/MediaBox [0 0 600 800]", sliver);
            assert_eq!(pages(&d)[0].crop(&d), [0.0, 0.0, 600.0, 800.0], "{sliver}");
        }

        let mut d = doc_with(0, "", "/CropBox null");
        let leaf = ObjRef { num: 3, generation: 0 };
        // Indirect box array and indirect coordinate numbers resolve cleanly.
        let w_ref = d.add(Object::Int(250));
        let h_ref = d.add(Object::Real(350.0));
        let box_ref = d.add(Object::Array(vec![Object::Int(0), Object::Int(0), Object::Ref(w_ref), Object::Ref(h_ref)]));
        d.update_dict(leaf, |dict| dict.set(b"CropBox".to_vec(), Object::Ref(box_ref))).unwrap();
        assert_eq!(pages(&d)[0].crop(&d), [0.0, 0.0, 250.0, 350.0]);
        d.update_dict(leaf, |dict| dict.set(b"CropBox".to_vec(), Object::Null)).unwrap();

        for extreme in [
            vec![Object::Real(-1e308), Object::Real(0.0), Object::Real(1e308), Object::Real(792.0)],
            vec![Object::Real(0.0), Object::Real(0.0), Object::Real(1e308), Object::Real(792.0)],
            vec![Object::Real(0.0), Object::Real(0.0), Object::Real(1e306), Object::Real(792.0)],
            vec![Object::Real(0.0), Object::Real(0.0), Object::Real(f64::NAN), Object::Real(792.0)],
        ] {
            d.update_dict(leaf, |dict| {
                dict.set(b"MediaBox".to_vec(), Object::Array(extreme.clone()));
                dict.set(b"UserUnit".to_vec(), Object::Real(1000.0));
            })
            .unwrap();
            let p = &pages(&d)[0];
            assert_eq!(p.crop(&d), [0.0, 0.0, 612.0, 792.0], "{extreme:?}");
            let (w, h) = p.display_size(&d);
            assert!(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0, "{extreme:?}: ({w}, {h})");
        }
    }
}
