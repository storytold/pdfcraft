//! Structure for the new pages. Every layout replaces the old page tree, so its parent
//! tree must refer only to the objects drawn in this pass.

use super::{Dict, Document, ObjRef, Object, XfaError};

pub(super) struct Structure {
    root: ObjRef,
    document: ObjRef,
    kids: Vec<Object>,
    /// Alternating keys and values, in increasing key order. A page maps to an array
    /// indexed by MCID, a widget to its individual Form element.
    parents: Vec<Object>,
}

impl Structure {
    pub(super) fn new(doc: &mut Document) -> Self {
        let root = doc.add(Object::Dict(Dict::new()));
        let document = doc.add(Object::Dict(Dict::new()));
        Self { root, document, kids: Vec::new(), parents: Vec::new() }
    }

    fn element(&mut self, doc: &mut Document, page: ObjRef, role: &str, kid: Object) -> Object {
        let mut element = Dict::new();
        element.set(b"Type".to_vec(), Object::name("StructElem"));
        element.set(b"S".to_vec(), Object::name(role));
        element.set(b"P".to_vec(), Object::Ref(self.document));
        element.set(b"Pg".to_vec(), Object::Ref(page));
        element.set(b"K".to_vec(), kid);
        let entry = Object::Ref(doc.add(Object::Dict(element)));
        self.kids.push(entry.clone());
        entry
    }

    fn parent(&mut self, value: Object) -> i64 {
        let key = (self.parents.len() / 2) as i64;
        self.parents.extend([Object::Int(key), value]);
        key
    }

    pub(super) fn text(&mut self, doc: &mut Document, page: ObjRef, spans: &mut Vec<Object>, content: &mut Vec<u8>) {
        let mcid = spans.len();
        spans.push(self.element(doc, page, "Span", Object::Int(mcid as i64)));
        content.extend_from_slice(format!("/Span <</MCID {mcid}>> BDC\n").as_bytes());
    }

    pub(super) fn widget(&mut self, doc: &mut Document, page: ObjRef, widget: ObjRef) -> Result<(), XfaError> {
        let mut objr = Dict::new();
        objr.set(b"Type".to_vec(), Object::name("OBJR"));
        objr.set(b"Obj".to_vec(), Object::Ref(widget));
        objr.set(b"Pg".to_vec(), Object::Ref(page));
        let form = self.element(doc, page, "Form", Object::Dict(objr));
        let key = self.parent(form);
        doc.update_dict(widget, |d| d.set(b"StructParent".to_vec(), Object::Int(key)))?;
        Ok(())
    }

    pub(super) fn page(&mut self, page: &mut Dict, spans: Vec<Object>) {
        if !spans.is_empty() {
            let key = self.parent(Object::Array(spans));
            page.set(b"StructParents".to_vec(), Object::Int(key));
        }
        page.set(b"Tabs".to_vec(), Object::name("S"));
    }

    pub(super) fn finish(self, doc: &mut Document, catalog: &mut Dict) {
        let mut mark = catalog.get(b"MarkInfo").map(|m| doc.resolve(m)).and_then(|m| m.as_dict().cloned()).unwrap_or_default();
        mark.set(b"Marked".to_vec(), Object::Bool(!self.kids.is_empty()));
        catalog.set(b"MarkInfo".to_vec(), Object::Dict(mark));
        if self.kids.is_empty() {
            catalog.remove(b"StructTreeRoot");
            return;
        }
        let mut document = Dict::new();
        document.set(b"Type".to_vec(), Object::name("StructElem"));
        document.set(b"S".to_vec(), Object::name("Document"));
        document.set(b"P".to_vec(), Object::Ref(self.root));
        document.set(b"K".to_vec(), Object::Array(self.kids));
        doc.set(self.document, Object::Dict(document));
        let mut tree = Dict::new();
        tree.set(b"Type".to_vec(), Object::name("StructTreeRoot"));
        tree.set(super::LAYOUT_KEY.to_vec(), Object::Bool(true));
        tree.set(b"K".to_vec(), Object::Ref(self.document));
        tree.set(b"ParentTreeNextKey".to_vec(), Object::Int((self.parents.len() / 2) as i64));
        let mut parents = Dict::new();
        parents.set(b"Nums".to_vec(), Object::Array(self.parents));
        tree.set(b"ParentTree".to_vec(), Object::Ref(doc.add(Object::Dict(parents))));
        doc.set(self.root, Object::Dict(tree));
        catalog.set(b"StructTreeRoot".to_vec(), Object::Ref(self.root));
    }
}
