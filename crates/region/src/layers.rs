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
    prune_properties(doc, page.obj)?;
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
        for key in [b"ON".as_slice(), b"OFF", b"Locked"] {
            if let Some(a) = d.get(key).map(|a| doc.resolve(a)).and_then(|a| a.as_array().cloned()) {
                d.set(key.to_vec(), Object::Array(a.into_iter().filter(|o| keep(o)).collect()));
            }
        }
        // The order, the radio groups and the usage rules name layers the page does not use.
        for key in [b"Order".as_slice(), b"RBGroups", b"AS"] {
            d.remove(key);
        }
        next.set(b"D".to_vec(), Object::Dict(d));
    }
    doc.update_dict(root, |c| c.set(b"OCProperties".to_vec(), Object::Dict(next))).map_err(|e| e.to_string())?;
    Ok(dropped)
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

/// Drop the page's `/Properties` entries that its content no longer names, so a layer whose
/// drawing was cut away is not kept alive by its resource entry.
fn prune_properties(doc: &mut Document, page: ObjRef) -> Result<(), String> {
    let page_obj = doc.get(page);
    let Some(pd) = page_obj.as_dict() else { return Ok(()) };
    let mut content: Vec<u8> = Vec::new();
    let contents = pd.get(b"Contents").map(|c| doc.resolve(c));
    let parts: Vec<Object> = match contents.as_deref() {
        Some(Object::Array(a)) => a.clone(),
        Some(_) => pd.get(b"Contents").cloned().into_iter().collect(),
        None => Vec::new(),
    };
    for p in parts {
        if let Object::Stream(s) = &*doc.resolve(&p) {
            content.extend(s.decoded().map_err(|e| e.to_string())?.iter().copied());
            content.push(b'\n');
        }
    }
    let live = live_layer_names(&content);
    let named = |name: &[u8]| live.iter().any(|l| l.as_slice() == name);
    let (res_ref, res) = match pd.get(b"Resources") {
        Some(Object::Ref(r)) => (Some(*r), doc.get(*r).as_dict().cloned()),
        Some(Object::Dict(d)) => (None, Some(d.clone())),
        _ => (None, None),
    };
    let Some(mut res) = res else { return Ok(()) };
    let props = res.get(b"Properties").map(|p| doc.resolve(p)).and_then(|p| p.as_dict().cloned());
    let Some(props) = props else { return Ok(()) };
    let mut kept = pdfcraft_cos::Dict::new();
    for (k, v) in props.iter() {
        if named(k) {
            kept.set(k.clone(), v.clone());
        }
    }
    res.set(b"Properties".to_vec(), Object::Dict(kept));
    match res_ref {
        Some(r) => doc.update_dict(r, |d| *d = res).map_err(|e| e.to_string()),
        None => doc.update_dict(page, |d| d.set(b"Resources".to_vec(), Object::Dict(res))).map_err(|e| e.to_string()),
    }
}

/// Property names that mark a block (`/OC /Name BDC ... EMC`) holding something drawn, plus any
/// name the scan cannot account for, which stays so an unreadable stream never hides a layer in use.
fn live_layer_names(content: &[u8]) -> Vec<Vec<u8>> {
    let text = content;
    let toks: Vec<&[u8]> = text.split(|b| b.is_ascii_whitespace()).filter(|t| !t.is_empty()).collect();
    let mut live: Vec<Vec<u8>> = Vec::new();
    let mut stack: Vec<Option<Vec<u8>>> = Vec::new();
    let mut seen: Vec<Vec<u8>> = Vec::new();
    let mut i = 0usize;
    while i < toks.len() {
        let t = toks[i];
        let opens = t == b"BDC" || t == b"BMC";
        if opens {
            let name = (i >= 2 && toks[i - 2] == b"/OC" && toks[i - 1].starts_with(b"/")).then(|| toks[i - 1][1..].to_vec());
            if let Some(n) = &name {
                seen.push(n.clone());
            }
            stack.push(name);
        } else if t == b"EMC" {
            stack.pop();
        } else if draws(t) {
            for n in stack.iter().flatten() {
                live.push(n.clone());
            }
        }
        i = i.saturating_add(1);
    }
    // Unbalanced nesting means the scan lost its place: keep every name it met.
    if !stack.is_empty() {
        return seen;
    }
    live
}

/// Whether a token paints: a string, an XObject or shading, an inline image or a path paint.
fn draws(t: &[u8]) -> bool {
    t.contains(&b'(') || t.contains(&b'<') || matches!(t, b"Do" | b"sh" | b"BI" | b"f" | b"F" | b"f*" | b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*")
}
