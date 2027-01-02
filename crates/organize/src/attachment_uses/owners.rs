//! Which page, annotation or catalog a use is named by, when it is found in an object that only
//! serves one of them (an `/AF` list, a second specification, an action).

use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{Document, Object};

use super::AttachmentUse;

pub(super) struct Owners {
    /// Object number to the page, annotation or catalog it belongs to.
    pub(super) named: HashMap<u32, AttachmentUse>,
    /// Indirect `/Annots` arrays, to the 1-based number of the first page that holds each.
    pub(super) annots: HashMap<u32, usize>,
}

struct Claims<'a> {
    doc: &'a Document,
    out: Owners,
    /// Lists already read, so one shared by many holders is read once.
    lists: HashSet<u32>,
}

/// The owners of the objects a page, an annotation or the catalog leads to through `/AF`, `/FS`
/// and `/A`. The first holder of an object names it.
pub(super) fn owners(doc: &Document) -> Owners {
    let mut c = Claims { doc, out: Owners { named: HashMap::new(), annots: HashMap::new() }, lists: HashSet::new() };
    if let Some(root) = doc.root() {
        c.claim(root.num, &AttachmentUse::Catalog);
        if let Some(af) = doc.get(root).as_dict().and_then(|d| d.get(b"AF")) {
            c.claim_list(af, &AttachmentUse::Catalog);
        }
    }
    for (i, page) in pdfcraft_model::pages(doc).iter().enumerate() {
        let number = i.saturating_add(1);
        let by = AttachmentUse::Page(number);
        c.claim(page.obj.num, &by);
        if let Some(af) = page.dict.get(b"AF") {
            c.claim_list(af, &by);
        }
        if let Some(annots) = page.dict.get(b"Annots") {
            c.annotations(annots, number);
        }
    }
    c.out
}

impl Claims<'_> {
    fn claim(&mut self, num: u32, by: &AttachmentUse) {
        self.out.named.entry(num).or_insert_with(|| by.clone());
    }

    /// `value`, a file specification or a list of them: the object itself and, of a list, its
    /// elements that are references.
    fn claim_list(&mut self, value: &Object, by: &AttachmentUse) {
        if let Object::Ref(r) = value {
            if !self.lists.insert(r.num) {
                return;
            }
            self.claim(r.num, by);
        }
        let list = self.doc.resolve(value);
        for item in list.as_array().into_iter().flatten() {
            if let Object::Ref(r) = item {
                self.claim(r.num, by);
            }
        }
    }

    /// The annotations of a page: each is named by the page, and so are the lists and actions it
    /// leads to.
    fn annotations(&mut self, annots: &Object, page: usize) {
        if let Object::Ref(r) = annots {
            if self.out.annots.contains_key(&r.num) {
                return;
            }
            self.out.annots.insert(r.num, page);
        }
        let by = AttachmentUse::Annotation { page };
        let list = self.doc.resolve(annots);
        for item in list.as_array().into_iter().flatten() {
            match item {
                Object::Ref(a) if !self.out.named.contains_key(&a.num) => {
                    self.claim(a.num, &by);
                    if let Ok(annot) = self.doc.try_get(a.num) {
                        self.helpers(&annot, &by);
                    }
                }
                Object::Dict(_) => self.helpers(item, &by),
                _ => {}
            }
        }
    }

    fn helpers(&mut self, annot: &Object, by: &AttachmentUse) {
        let Some(dict) = annot.as_dict() else { return };
        for key in [b"AF".as_slice(), b"FS".as_slice()] {
            if let Some(value) = dict.get(key) {
                self.claim_list(value, by);
            }
        }
        if let Some(Object::Ref(action)) = dict.get(b"A") {
            self.claim(action.num, by);
        }
    }
}
