//! The walk over everything reachable from the trailer.

use std::collections::{BTreeSet, HashSet};

use pdfcraft_cos::Object;

use super::scan::refs_in;
use super::{AttachmentUse, Check, OrganizeError, unchecked};

impl Check<'_> {
    /// Visit each object reachable from the trailer once, noting those that use the file.
    pub(super) fn walk(&self, found: &mut BTreeSet<AttachmentUse>) -> Result<(), OrganizeError> {
        let mut pending: Vec<u32> = refs_in(&Object::Dict(self.doc.trailer().clone()), false).into_iter().map(|r| r.num).collect();
        let known: HashSet<u32> = self.doc.object_numbers().into_iter().collect();
        let mut seen: HashSet<u32> = HashSet::new();
        let mut own_edges = self.own_edges.clone();
        while let Some(num) = pending.pop() {
            // A reference to an object the file does not have reads as null (ISO 32000-2 §7.3.10).
            if !known.contains(&num) || !seen.insert(num) {
                continue;
            }
            if seen.len() > self.cap {
                return Err(unchecked("the document has too many objects"));
            }
            let object = self.doc.try_get(num).map_err(|e| unchecked(&format!("object {num} could not be read: {e}")))?;
            if !self.skip.contains(&num) {
                self.report(num, &object, found);
            }
            // What only the attachment's own specification reaches is not the document using it.
            if self.own_spec.contains(&num) {
                continue;
            }
            let mut edges: Vec<u32> = refs_in(&object, false).into_iter().map(|r| r.num).collect();
            if self.tree.contains(&num) {
                // The same edges leave a tree that holds the specification directly.
                edges.retain(|n| match own_edges.get_mut(n) {
                    Some(left) if *left > 0 => {
                        *left -= 1;
                        false
                    }
                    _ => true,
                });
            }
            pending.extend(edges);
        }
        Ok(())
    }

    /// Note the uses of the file in object `num`, by its page or annotation when it has one.
    fn report(&self, num: u32, object: &Object, found: &mut BTreeSet<AttachmentUse>) {
        if let Some(&page) = self.owners.annots.get(&num) {
            self.annotations_using(object.as_array().map_or(std::slice::from_ref(object), Vec::as_slice), page, found);
            return;
        }
        let owner = self.owners.named.get(&num);
        let tops = self.tops.contains(&num);
        let mut page_only = None;
        if let (Some(AttachmentUse::Page(page)), Some(dict)) = (owner, object.as_dict()) {
            // A direct annotation is named as an annotation, not by its page.
            if let Some(Object::Array(direct)) = dict.get(b"Annots") {
                self.annotations_using(direct, *page, found);
                let mut rest = dict.clone();
                rest.remove(b"Annots");
                page_only = Some(Object::Dict(rest));
            }
        }
        if self.finds(page_only.as_ref().unwrap_or(object), tops) {
            found.insert(owner.cloned().unwrap_or(AttachmentUse::Other(num)));
        }
    }

    fn annotations_using(&self, annots: &[Object], page: usize, found: &mut BTreeSet<AttachmentUse>) {
        if annots.iter().any(|a| self.finds(a, false)) {
            found.insert(AttachmentUse::Annotation { page });
        }
    }
}
