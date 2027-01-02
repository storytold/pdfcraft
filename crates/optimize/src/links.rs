//! Clean Up: links and bookmarks whose destination doesn't exist, and named destinations nothing
//! refers to.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString};

/// Named destinations whose target page exists: the `/Names /Dests` tree and the old `/Dests`
/// dictionary.
fn named_dests(doc: &Document, pages: &HashSet<ObjRef>, count: usize) -> HashSet<Vec<u8>> {
    let mut out = HashSet::new();
    let Some(cat) = doc.root().and_then(|r| doc.get(r).as_dict().cloned()) else { return out };
    if let Some(d) = cat.get(b"Dests").map(|d| doc.resolve(d)).and_then(|d| d.as_dict().cloned()) {
        out.extend(d.iter().filter(|(_, v)| valid_explicit(doc, v, pages, count)).map(|(k, _)| k.clone()));
    }
    if let Some(tree) = names_tree(doc, &cat) {
        for (k, v) in tree_entries(doc, &tree) {
            if valid_explicit(doc, &v, pages, count) {
                out.insert(k);
            }
        }
    }
    out
}

fn names_tree(doc: &Document, cat: &Dict) -> Option<Object> {
    let names = cat.get(b"Names").map(|n| doc.resolve(n)).and_then(|n| n.as_dict().cloned())?;
    names.get(b"Dests").cloned()
}

/// A name tree's entries (key bytes, value), flattened.
fn tree_entries(doc: &Document, node: &Object) -> Vec<(Vec<u8>, Object)> {
    let mut out = Vec::new();
    let mut queue = VecDeque::from([(node.clone(), 0usize)]);
    let mut seen = HashSet::new();
    while let Some((n, depth)) = queue.pop_front() {
        if depth > 64 {
            continue;
        }
        if let Object::Ref(r) = n
            && !seen.insert(r)
        {
            continue;
        }
        let Some(d) = doc.resolve(&n).as_dict().cloned() else { continue };
        if let Some(a) = d.get(b"Names").map(|x| doc.resolve(x)).and_then(|x| x.as_array().cloned()) {
            for pair in a.chunks(2) {
                if let [k, v] = pair
                    && let Some(s) = doc.resolve(k).as_string()
                {
                    out.push((s.bytes.clone(), v.clone()));
                }
            }
        }
        // A kids array shared by reference is read once, and only kids not yet seen are queued:
        // nodes sharing one array can't multiply the queue.
        if let Some(kids) =
            d.get(b"Kids").filter(|k| !matches!(k, Object::Ref(r) if !seen.insert(*r))).map(|x| doc.resolve(x)).and_then(|x| x.as_array().cloned())
        {
            queue.extend(kids.into_iter().filter(|k| !matches!(k, Object::Ref(r) if seen.contains(r))).map(|k| (k, depth + 1)));
        }
    }
    out
}

/// Inspect a direct value in place. Only references need the document's resolver.
fn with_resolved<T>(doc: &Document, value: &Object, f: impl FnOnce(&Object) -> T) -> T {
    match value {
        Object::Ref(_) => f(&doc.resolve(value)),
        direct => f(direct),
    }
}

/// [`dest_name`] without a copy.
fn dest_name_ref(o: &Object) -> Option<&[u8]> {
    match o {
        Object::String(s) => Some(&s.bytes[..]),
        Object::Name(n) => Some(&n[..]),
        _ => None,
    }
}

/// The name a destination refers to, if it is a named one.
fn dest_name(o: &Object) -> Option<Vec<u8>> {
    match o {
        Object::String(s) => Some(s.bytes.clone()),
        Object::Name(n) => Some(n.to_vec()),
        _ => None,
    }
}

/// Whether an explicit destination targets one of the document's pages.
fn valid_explicit(doc: &Document, o: &Object, pages: &HashSet<ObjRef>, count: usize) -> bool {
    let check = |a: &[Object]| match a.first() {
        Some(Object::Ref(r)) => pages.contains(r),
        Some(Object::Int(i)) => usize::try_from(*i).is_ok_and(|i| i < count),
        _ => false,
    };
    with_resolved(doc, o, |o| match o {
        Object::Array(a) => check(a),
        Object::Dict(d) => d.get(b"D").is_some_and(|v| with_resolved(doc, v, |v| v.as_array().is_some_and(|a| check(a)))),
        _ => false,
    })
}

/// Only a local destination can be invalid in this document. Other actions stay unchanged.
fn valid_destination(doc: &Document, d: &Dict, pages: &HashSet<ObjRef>, count: usize, names: &HashSet<Vec<u8>>) -> bool {
    let valid = |v: &Object| with_resolved(doc, v, |o| valid_explicit(doc, o, pages, count) || dest_name_ref(o).is_some_and(|n| names.contains(n)));
    if let Some(dest) = d.get(b"Dest") {
        return valid(dest);
    }
    let Some(action) = d.get(b"A") else { return true };
    with_resolved(doc, action, |o| {
        let Some(a) = o.as_dict() else { return true };
        a.name(b"S") != Some(b"GoTo") || a.get(b"D").is_none_or(valid)
    })
}

/// Remove links whose destination is missing, and clear the destination of such bookmarks
/// (they stay, so their children do too). Returns (links, bookmarks).
pub(crate) fn remove_invalid(doc: &mut Document, pages: &[ObjRef]) -> Result<(usize, usize), pdfcraft_cos::CosError> {
    let set: HashSet<ObjRef> = pages.iter().copied().collect();
    let names = named_dests(doc, &set, pages.len());
    let mut links = 0;
    let mut filter = |doc: &Document, annots: &[Object]| {
        let keep: Vec<_> = annots
            .iter()
            .filter(|x| {
                with_resolved(doc, x, |o| {
                    o.as_dict().is_none_or(|d| d.name(b"Subtype") != Some(b"Link") || valid_destination(doc, d, &set, pages.len(), &names))
                })
            })
            .cloned()
            .collect();
        if keep.len() == annots.len() {
            return None;
        }
        links += annots.len() - keep.len();
        Some(Object::Array(keep))
    };
    // Only visited pages get the filtered array. Other holders keep the original and its generations.
    let mut replacements = HashMap::new();
    for p in pages {
        let page = doc.get(*p);
        let Some(raw) = page.as_dict().and_then(|d| d.get(b"Annots")) else { continue };
        let updated = match raw {
            Object::Ref(r) => {
                let held = doc.resolve(raw);
                let Some(annots) = held.as_array() else { continue };
                let replacement = replacements.entry(r.num).or_insert_with(|| filter(doc, annots).map(|a| doc.add(a)));
                replacement.map(Object::Ref)
            }
            Object::Array(annots) => filter(doc, annots),
            _ => None,
        };
        if let Some(value) = updated {
            doc.update_dict(*p, |d| d.set(b"Annots".to_vec(), value))?;
        }
    }
    // Bookmarks, depth-first.
    let mut bookmarks = 0;
    let first = doc
        .root()
        .and_then(|r| doc.get(r).as_dict().cloned())
        .and_then(|c| c.get(b"Outlines").map(|o| doc.resolve(o)).and_then(|o| o.as_dict().and_then(|d| d.reference(b"First"))));
    let mut stack: Vec<ObjRef> = first.into_iter().collect();
    let mut seen = HashSet::new();
    while let Some(r) = stack.pop() {
        if !seen.insert(r) || seen.len() > 100_000 {
            continue;
        }
        let item = doc.get(r);
        let Some(d) = item.as_dict() else { continue };
        if let Some(n) = d.reference(b"Next") {
            stack.push(n);
        }
        if let Some(f) = d.reference(b"First") {
            stack.push(f);
        }
        if !valid_destination(doc, d, &set, pages.len(), &names) {
            doc.update_dict(r, |d| {
                d.remove(b"Dest");
                d.remove(b"A");
            })?;
            bookmarks += 1;
        }
    }
    Ok((links, bookmarks))
}

/// Every named destination some reachable object refers to (links, bookmarks, actions, open action).
fn referenced_names(doc: &Document) -> HashSet<Vec<u8>> {
    let mut out = HashSet::new();
    let mut seen = HashSet::new();
    let mut named_refs = HashSet::new();
    let mut named_held: std::collections::HashMap<*const Object, Arc<Object>> = std::collections::HashMap::new();
    let mut stack = vec![Object::Dict(doc.trailer().clone())];
    if let Some(r) = doc.root() {
        stack.push(Object::Ref(r));
    }
    while let Some(o) = stack.pop() {
        match o {
            Object::Ref(r) => {
                if seen.insert(r) {
                    stack.push(doc.get(r).as_ref().clone());
                }
            }
            Object::Dict(d) => {
                // Resolve first: /Dest and a GoTo's /D may be an indirect reference to the name
                // string, and an unresolved ref has no name, so the destination it uses would
                // look unreferenced and be removed. A GoToR or GoToE /D names a destination in
                // another document, so it does not count as a use of this one's.
                // A name given by reference is copied once, however many dictionaries (or aliases
                // of the object) name it. The objects are kept so an address is never reused.
                let mut named = |x: Option<&Object>| {
                    let x = x?;
                    if let Object::Ref(r) = x
                        && !named_refs.insert(*r)
                    {
                        return None;
                    }
                    let held = doc.resolve(x);
                    if matches!(x, Object::Ref(_)) && named_held.insert(Arc::as_ptr(&held), held.clone()).is_some() {
                        return None;
                    }
                    dest_name(held.as_ref())
                };
                if let Some(n) = named(d.get(b"Dest")) {
                    out.insert(n);
                }
                if d.name(b"S") == Some(b"GoTo")
                    && let Some(n) = named(d.get(b"D"))
                {
                    out.insert(n);
                }
                stack.extend(d.iter().map(|(_, v)| v.clone()));
            }
            Object::Array(a) => stack.extend(a),
            Object::Stream(s) => stack.push(Object::Dict(s.dict)),
            _ => {}
        }
    }
    out
}

/// Remove named destinations nothing refers to. Returns how many went.
pub(crate) fn remove_unreferenced_dests(doc: &mut Document) -> Result<usize, pdfcraft_cos::CosError> {
    let Some(root) = doc.root() else { return Ok(0) };
    let cat = doc.get(root).as_dict().cloned().unwrap_or_default();
    let used = referenced_names(doc);
    let mut removed = 0;
    if let Some(tree) = names_tree(doc, &cat) {
        let entries = tree_entries(doc, &tree);
        let keep: Vec<(Vec<u8>, Object)> = entries.iter().filter(|(k, _)| used.contains(k)).cloned().collect();
        if keep.len() != entries.len() {
            removed += entries.len() - keep.len();
            let mut keep = keep;
            keep.sort_by(|a, b| a.0.cmp(&b.0));
            let mut arr = Vec::with_capacity(keep.len() * 2);
            for (k, v) in keep {
                arr.push(Object::String(PdfString::literal(k)));
                arr.push(v);
            }
            let mut node = Dict::new();
            node.set(b"Names".to_vec(), Object::Array(arr));
            let node = doc.add(Object::Dict(node));
            let names_obj = cat.get(b"Names").cloned();
            match names_obj {
                Some(Object::Ref(r)) => doc.update_dict(r, |n| n.set(b"Dests".to_vec(), Object::Ref(node)))?,
                _ => doc.update_dict(root, |c| {
                    if let Some(Object::Dict(n)) = c.get_mut(b"Names") {
                        n.set(b"Dests".to_vec(), Object::Ref(node));
                    }
                })?,
            }
        }
    }
    if let Some(old) = cat.get(b"Dests") {
        let d = doc.resolve(old).as_dict().cloned().unwrap_or_default();
        let mut keep = Dict::new();
        for (k, v) in d.iter() {
            if used.contains(k) {
                keep.set(k.clone(), v.clone());
            } else {
                removed += 1;
            }
        }
        if keep.len() != d.len() {
            match old {
                Object::Ref(r) => doc.set(*r, Object::Dict(keep)),
                _ => doc.update_dict(root, |c| c.set(b"Dests".to_vec(), Object::Dict(keep)))?,
            }
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_link_cleanup_only_repoints_the_pages_it_checked() {
        let mut doc = Document::new_empty();
        let mut link = Dict::new();
        link.set(b"Subtype".to_vec(), Object::name("Link"));
        link.set(b"Dest".to_vec(), Object::name("missing"));
        let mut note = Dict::new();
        note.set(b"Subtype".to_vec(), Object::name("Text"));
        let original = doc.add(Object::Array(vec![Object::Dict(note), Object::Dict(link)]));
        let mut page = Dict::new();
        page.set(b"Annots".to_vec(), Object::Ref(original));
        let [first, second, other] = std::array::from_fn(|_| doc.add(page.clone()));

        assert_eq!(remove_invalid(&mut doc, &[first, second]).unwrap(), (1, 0));
        let annotations = |p| doc.get(p).as_dict().unwrap().reference(b"Annots").unwrap();
        let filtered = annotations(first);
        assert_eq!(annotations(second), filtered);
        assert_eq!(annotations(other), original);
        assert_eq!(doc.get(original).as_array().unwrap().len(), 2);
        assert_eq!(doc.get(filtered).as_array().unwrap().len(), 1);
    }
}
