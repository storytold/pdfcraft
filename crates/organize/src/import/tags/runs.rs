//! Grouped Combine copies a file's tags once. When another file interrupts it, partition
//! that rebuilt tree by visible run, preserving the source reading order within each run.
//! Only elements spanning a boundary need additional dictionaries.

use std::collections::BTreeMap;

use super::{Dict, Document, HashMap, MAX_DEPTH, MAX_NODES, ObjRef, Object, OrganizeError};

pub(super) fn ordered(
    out: &mut Document,
    runs: &HashMap<ObjRef, usize>,
    kids: Vec<Object>,
    sources: &[(usize, Vec<ObjRef>)],
    parents: &mut [(i64, Object)],
) -> Result<Vec<Object>, OrganizeError> {
    let mut split = Split { out, runs, parents, remaining: MAX_NODES };
    let mut parts = Vec::new();
    let mut kids = kids.into_iter();
    for (count, pages) in sources {
        let mut own = Vec::new();
        for kid in kids.by_ref().take(*count) {
            if let Object::Ref(r) = kid {
                own.extend(split.element(r, None, 0)?);
            }
        }
        // A top-level element with no page stays next to its preceding sibling, or the first
        // paged one if it comes first, as inside an element. Siblings are one source's: with no
        // paged one, it goes in that source's first run. The sort is stable.
        let first = pages.iter().filter_map(|page| runs.get(page)).min().copied().unwrap_or_default();
        let mut near = own.iter().find_map(|(run, _)| (*run != 0).then_some(*run)).unwrap_or(first);
        for (run, _) in &mut own {
            if *run == 0 {
                *run = near;
            } else {
                near = *run;
            }
        }
        parts.append(&mut own);
    }
    parts.sort_by_key(|(run, _)| *run);
    Ok(parts.into_iter().map(|(_, r)| Object::Ref(r)).collect())
}

/// What a direct content item names in the parent tree: an object reference's object, or a
/// marked-content reference's form stream and ID. Other items belong to one page, which is
/// one run.
fn shared_content(item: &Dict) -> Option<(ObjRef, Option<i64>)> {
    if let Some(object) = item.reference(b"Obj") {
        return Some((object, None));
    }
    let stream = item.reference(b"Stm")?;
    Some((stream, item.get(b"MCID").and_then(Object::as_int)))
}

struct Split<'a> {
    out: &'a mut Document,
    runs: &'a HashMap<ObjRef, usize>,
    parents: &'a mut [(i64, Object)],
    remaining: usize,
}

impl Split<'_> {
    /// Walk only the elements just built by `Walk::element`: /K is an array of element
    /// references, integers and direct MCR or OBJR dictionaries. The page can be inherited.
    fn element(&mut self, r: ObjRef, inherited: Option<ObjRef>, depth: usize) -> Result<Vec<(usize, ObjRef)>, OrganizeError> {
        if depth >= MAX_DEPTH {
            return Err(OrganizeError::Invalid("the combined tags are nested too deeply to interleave".into()));
        }
        let mut element = self.out.get(r).as_dict().cloned().ok_or_else(|| OrganizeError::Invalid("missing combined structure element".into()))?;
        let page = element.reference(b"Pg").or(inherited);
        let default = page.and_then(|p| self.runs.get(&p).copied()).unwrap_or_default();
        let Some(Object::Array(kids)) = element.remove(b"K") else { return Ok(vec![(default, r)]) };
        let mut items = Vec::new();
        // The run of the first paged reference to each shared object or form's marked content.
        let mut shared: HashMap<(ObjRef, Option<i64>), usize> = HashMap::new();
        for kid in kids {
            if let Object::Ref(child) = kid {
                for (run, part) in self.element(child, page, depth.saturating_add(1))? {
                    items.push((run, None, Object::Ref(part)));
                }
            } else {
                let run = kid.as_dict().and_then(|d| d.reference(b"Pg")).and_then(|p| self.runs.get(&p)).copied().unwrap_or(default);
                let key = kid.as_dict().and_then(shared_content);
                if let Some(key) = key
                    && run != 0
                {
                    shared.entry(key).or_insert(run);
                }
                items.push((run, key, kid));
            }
        }
        // The parent tree names one owner for shared content, so all the references to it go in
        // one fragment: the first paged one's run, including those listed before it.
        for (run, key, _) in &mut items {
            if let Some(first) = key.and_then(|key| shared.get(&key)) {
                *run = *first;
            }
        }
        // A section without a page stays next to its preceding sibling, or the first
        // paged sibling if the section comes first.
        let mut near = items.iter().find_map(|(run, _, _)| (*run != 0).then_some(*run)).unwrap_or(default);
        let mut groups: BTreeMap<usize, Vec<Object>> = BTreeMap::new();
        for (run, key, item) in items {
            if run != 0 {
                near = run;
            }
            // Shared content with no paged reference stays where its first reference lands.
            if let Some(key) = key {
                near = *shared.entry(key).or_insert(near);
            }
            groups.entry(near).or_default().push(item);
        }
        let mut parts = Vec::new();
        let mut continuation = Dict::new();
        if groups.len() > 1 {
            // Share large attributes across continuations. Keep unique IDs and text alternatives
            // on the first piece alone. Bound the total size of the repeated dictionary entries.
            let mut cost = 1usize;
            for (key, value) in element.iter() {
                if matches!(key.as_slice(), b"ID" | b"ActualText" | b"Alt" | b"E") {
                    continue;
                }
                cost = cost.saturating_add(key.len()).saturating_add(1);
                let shared = match value {
                    Object::Array(_) | Object::Dict(_) | Object::String(_) => Object::Ref(self.out.add(value.clone())),
                    Object::Name(name) => {
                        cost = cost.saturating_add(name.len());
                        value.clone()
                    }
                    _ => value.clone(),
                };
                continuation.set(key.clone(), shared);
            }
            let extra = cost.saturating_mul(groups.len().saturating_sub(1));
            self.remaining =
                self.remaining.checked_sub(extra).ok_or_else(|| OrganizeError::Invalid("too many structure entries to interleave".into()))?;
        }
        for (run, kids) in groups {
            let (part, mut d) = if parts.is_empty() {
                (r, std::mem::take(&mut element))
            } else {
                let part = self.out.add(Object::Null);
                for kid in &kids {
                    if let Object::Ref(child) = kid {
                        self.out.update_dict(*child, |d| d.set(b"P".to_vec(), Object::Ref(part)))?;
                    } else {
                        self.move_owner(kid, page, r, part);
                    }
                }
                (part, continuation.clone())
            };
            d.set(b"K".to_vec(), Object::Array(kids));
            self.out.set(part, Object::Dict(d));
            parts.push((run, part));
        }
        Ok(parts)
    }

    /// Keep each page, form and annotation's existing parent-tree key. Only the owner of
    /// content directly in a split element has changed.
    fn move_owner(&mut self, kid: &Object, page: Option<ObjRef>, old: ObjRef, new: ObjRef) {
        let d = kid.as_dict();
        let object = d.and_then(|d| d.reference(b"Obj"));
        let Some(owner) = object.or_else(|| d.and_then(|d| d.reference(b"Stm").or_else(|| d.reference(b"Pg")))).or(page) else { return };
        let held = self.out.get(owner);
        let dict = match &*held {
            Object::Stream(s) => &s.dict,
            Object::Dict(d) => d,
            _ => return,
        };
        let key = if object.is_some() { b"StructParent".as_slice() } else { b"StructParents" };
        let Some(index) = dict.get(key).and_then(Object::as_int).and_then(|k| usize::try_from(k).ok()) else { return };
        let Some((_, entry)) = self.parents.get_mut(index) else { return };
        let slot = match entry {
            Object::Array(a) => kid.as_int().or_else(|| d?.get(b"MCID")?.as_int()).and_then(|i| usize::try_from(i).ok()).and_then(|i| a.get_mut(i)),
            other => Some(other),
        };
        if let Some(slot) = slot
            && slot.as_ref() == Some(old)
        {
            *slot = Object::Ref(new);
        }
    }
}
