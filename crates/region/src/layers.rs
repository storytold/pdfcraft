// Copyright (c) 2026 Ken Mantle (KenM76)
// SPDX-License-Identifier: MIT

//! Layers the new page no longer draws anything on leave the file with their content: their
//! names and states are not the area's.

use std::collections::HashSet;

use pdfcraft_cos::{Document, ObjRef, Object};

/// Most objects the walk from the page visits before it gives up.
const MAX_VISITED: usize = 500_000;

/// Remove every layer that is not reachable from the page (its resources, form XObjects, images
/// and annotations) from `/OCProperties`, and the properties entry itself when none is left.
/// Returns how many layers went.
pub(crate) fn drop_unused(doc: &mut Document) -> Result<usize, String> {
    let root = doc.root().ok_or("the new document has no catalog")?;
    let catalog = doc.get(root);
    let Some(props) = catalog.as_dict().and_then(|c| c.get(b"OCProperties")).map(|p| doc.resolve(p)) else { return Ok(0) };
    let Some(props) = props.as_dict().cloned() else { return Ok(0) };
    let page = pdfcraft_model::page_at(doc, 0).ok_or("the new document has no page")?;
    let used = reachable(doc, page.obj)?;
    let all: Vec<Object> = props.get(b"OCGs").map(|g| doc.resolve(g)).and_then(|g| g.as_array().cloned()).unwrap_or_default();
    let keep = |o: &Object| o.as_ref().is_some_and(|r| used.contains(&r));
    let kept: Vec<Object> = all.iter().filter(|o| keep(o)).cloned().collect();
    let dropped = all.len().saturating_sub(kept.len());
    let mut next = props.clone();
    if kept.is_empty() {
        doc.update_dict(root, |c| {
            c.remove(b"OCProperties");
        })
        .map_err(|e| e.to_string())?;
        return Ok(dropped);
    }
    next.set(b"OCGs".to_vec(), Object::Array(kept));
    next.remove(b"Configs");
    if let Some(d) = props.get(b"D").map(|d| doc.resolve(d)).and_then(|d| d.as_dict().cloned()) {
        let mut d = d;
        if let Some(a) = d.get(b"Order").map(|a| doc.resolve(a)).and_then(|a| a.as_array().cloned()) {
            d.set(b"Order".to_vec(), Object::Array(order_kept(&a, &keep, 0)));
        }
        for key in [b"ON".as_slice(), b"OFF", b"Locked"] {
            if let Some(a) = d.get(key).map(|a| doc.resolve(a)).and_then(|a| a.as_array().cloned()) {
                d.set(key.to_vec(), Object::Array(a.into_iter().filter(|o| keep(o)).collect()));
            }
        }
        // The radio groups and the usage rules name layers the page does not use.
        for key in [b"RBGroups".as_slice(), b"AS"] {
            d.remove(key);
        }
        next.set(b"D".to_vec(), Object::Dict(d));
    }
    doc.update_dict(root, |c| c.set(b"OCProperties".to_vec(), Object::Dict(next))).map_err(|e| e.to_string())?;
    Ok(dropped)
}

/// The panel order with the layers `keep` refuses removed: a folder (a nested array) stays while
/// something in it does, with its label (a string first inside it, as the layers panel reads it,
/// or the string before it).
pub(crate) fn order_kept(items: &[Object], keep: &dyn Fn(&Object) -> bool, depth: usize) -> Vec<Object> {
    let mut out = Vec::new();
    let mut label: Option<&Object> = None;
    let mut own: Option<Object> = None;
    for (at, item) in items.iter().enumerate() {
        match item {
            Object::String(_) if at == 0 && depth > 0 => own = Some(item.clone()),
            Object::Array(inner) if depth < 16 => {
                let inner = order_kept(inner, keep, depth.saturating_add(1));
                if !inner.is_empty() {
                    out.extend(label.take().cloned());
                    out.push(Object::Array(inner));
                }
                label = None;
            }
            Object::String(_) => label = Some(item),
            o if keep(o) => {
                label = None;
                out.push(o.clone());
            }
            _ => label = None,
        }
    }
    if !out.is_empty() {
        out.splice(0..0, own);
    }
    out
}

/// Every object reachable from `start` without going up through `/Parent`.
fn reachable(doc: &Document, start: ObjRef) -> Result<HashSet<ObjRef>, String> {
    let mut seen: HashSet<ObjRef> = HashSet::new();
    let mut work = vec![start];
    while let Some(r) = work.pop() {
        if !seen.insert(r) {
            continue;
        }
        if seen.len() > MAX_VISITED {
            return Err("the page reaches too many objects to find which layers it uses".into());
        }
        let obj = doc.get(r);
        refs_of(&obj, &mut work);
    }
    Ok(seen)
}

fn refs_of(o: &Object, out: &mut Vec<ObjRef>) {
    match o {
        Object::Ref(r) => out.push(*r),
        Object::Array(a) => a.iter().for_each(|x| refs_of(x, out)),
        Object::Dict(d) => d.iter().filter(|(k, _)| k.as_slice() != b"Parent").for_each(|(_, v)| refs_of(v, out)),
        Object::Stream(s) => s.dict.iter().filter(|(k, _)| k.as_slice() != b"Parent").for_each(|(_, v)| refs_of(v, out)),
        _ => {}
    }
}
