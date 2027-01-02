//! Reading what a value refers to, without following references.

use std::collections::HashSet;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use super::Check;

/// The longest run of objects that are only a reference to the next that is followed.
const MAX_HOPS: usize = 32;

/// `value`'s object number when it is a reference, then each object that is only a reference to
/// the next, up to [`MAX_HOPS`].
pub(crate) fn chain(doc: &Document, value: &Object) -> Vec<u32> {
    let mut out = Vec::new();
    let mut next = if let Object::Ref(r) = value { Some(r.num) } else { None };
    while let Some(num) = next {
        if out.len() >= MAX_HOPS || out.contains(&num) {
            break;
        }
        out.push(num);
        next = match doc.try_get(num).as_deref() {
            Ok(Object::Ref(r)) => Some(r.num),
            _ => None,
        };
    }
    out
}

/// Call `f` on `o` and on every value nested directly inside it (array elements, dictionary
/// values, a stream's dictionary), until `f` returns true. `skip_tree` leaves out the values of
/// `/EmbeddedFiles` entries. Returns whether `f` stopped it.
fn direct_values<'o>(o: &'o Object, skip_tree: bool, f: &mut impl FnMut(&'o Object) -> bool) -> bool {
    let mut pending = vec![o];
    while let Some(o) = pending.pop() {
        if f(o) {
            return true;
        }
        let entries = |d: &'o Dict| d.iter().filter(move |(k, _)| !(skip_tree && k.as_slice() == b"EmbeddedFiles")).map(|(_, v)| v);
        match o {
            Object::Array(a) => pending.extend(a.iter()),
            Object::Dict(d) => pending.extend(entries(d)),
            Object::Stream(s) => pending.extend(entries(&s.dict)),
            _ => {}
        }
    }
    false
}

/// Every reference inside `o`, without following any. `skip_tree` leaves `/EmbeddedFiles` out.
pub(super) fn refs_in(o: &Object, skip_tree: bool) -> Vec<ObjRef> {
    let mut out = Vec::new();
    direct_values(o, skip_tree, &mut |v| {
        if let Object::Ref(r) = v {
            out.push(*r);
        }
        false
    });
    out
}

impl Check<'_> {
    /// Whether `o` mentions a target or opens the file by its key. `skip_tree` is for the objects
    /// that hold the name tree, whose `/EmbeddedFiles` is not a use.
    pub(super) fn finds(&self, o: &Object, skip_tree: bool) -> bool {
        direct_values(o, skip_tree, &mut |v| match v {
            Object::Ref(r) => self.targets.contains(&r.num),
            Object::Dict(d) => self.opens_by_key(d),
            Object::Stream(s) => self.opens_by_key(&s.dict),
            _ => false,
        })
    }

    /// Whether `d` is an embedded go-to action that opens the child file filed under the key, or
    /// goes through it to a file inside: `/T` with `/R /C` and `/N`, and no `/F` (a `/F` that is null, or that refers to nothing, is no `/F`).
    fn opens_by_key(&self, d: &Dict) -> bool {
        let resolved = |key: &[u8]| d.get(key).map(|o| self.doc.resolve(o));
        if resolved(b"S").as_deref().and_then(Object::as_name) != Some(b"GoToE") || resolved(b"F").is_some_and(|f| !matches!(*f, Object::Null)) {
            return false;
        }
        d.get(b"T").is_some_and(|t| {
            self.once(t, |t| {
                let Some(t) = t.as_dict() else { return false };
                t.get(b"R").map(|r| self.doc.resolve(r)).as_deref().and_then(Object::as_name) == Some(b"C")
                    && t.get(b"N").is_some_and(|n| self.once(n, |n| n.as_string().is_some_and(|n| n.to_text() == self.key)))
            })
        })
    }

    /// `test` of what `value` resolves to, remembered by object number when it is a reference.
    fn once(&self, value: &Object, test: impl FnOnce(&Object) -> bool) -> bool {
        let Object::Ref(r) = value else { return test(value) };
        let known = self.opens.borrow().get(&r.num).copied();
        known.unwrap_or_else(|| {
            let answer = test(&self.doc.resolve(value));
            self.opens.borrow_mut().insert(r.num, answer);
            answer
        })
    }
}

/// The numbers of the objects that make up the `/EmbeddedFiles` name tree: its root, `/Kids` and
/// the arrays that hold them and the entries. At most `cap` are read.
pub(super) fn tree_nodes(doc: &Document, cap: usize) -> HashSet<u32> {
    let mut nodes = HashSet::new();
    let Some(root) = doc.root() else { return nodes };
    let catalog = doc.get(root);
    let names = catalog.as_dict().and_then(|c| c.get(b"Names")).map(|n| doc.resolve(n));
    let Some(top) = names.as_deref().and_then(Object::as_dict).and_then(|n| n.get(b"EmbeddedFiles")) else { return nodes };
    let mut pending = vec![top.clone()];
    while let Some(node) = pending.pop() {
        let steps = chain(doc, &node);
        if let Some(first) = steps.first()
            && (nodes.len() >= cap || nodes.contains(first))
        {
            continue;
        }
        nodes.extend(steps);
        let node = doc.resolve(&node);
        let Some(dict) = node.as_dict() else { continue };
        nodes.extend(dict.get(b"Names").into_iter().flat_map(|n| chain(doc, n)));
        let Some(kids) = dict.get(b"Kids") else { continue };
        let steps = chain(doc, kids);
        // An array of kids that nodes share is followed once, so each kid is visited once.
        if steps.first().is_some_and(|n| nodes.contains(n)) {
            continue;
        }
        nodes.extend(steps);
        pending.extend(doc.resolve(kids).as_array().into_iter().flatten().cloned());
    }
    nodes
}

/// The object number of the catalog's `/Names` dictionary when it is indirect.
pub(super) fn names_object(doc: &Document) -> Option<u32> {
    match doc.get(doc.root()?).as_dict()?.get(b"Names") {
        Some(Object::Ref(r)) => Some(r.num),
        _ => None,
    }
}
