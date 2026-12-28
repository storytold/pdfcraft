//! Extract and Split, and Combine, Insert and Replace with some of a file's pages: the fonts, patterns and
//! graphics states (with their soft masks) of the pages' resources that nothing in the part names leave it.
//! They came along with a resource dictionary the chosen pages share with others, and can hold those pages'
//! text and images.
//!
//! Nothing can use a resource by name without writing the name, so an entry goes only when its
//! name is written in no stream or string the part uses, whichever dictionary a reader would look
//! it up in. What only an unnamed entry leads to is not read, or it would keep the names it writes.
//! If a stream can't be read whole, every entry stays.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use pdfcraft_cos::{DecodeBudget, Dict, Document, ObjRef, Object};
use pdfcraft_model::names::find_names;

use crate::OrganizeError;

/// Most data decoded while looking for names; past it nothing is removed.
const MAX_READ: usize = 1 << 31;

/// The categories an entry can leave. `/ColorSpace` is not one: `/DefaultRGB` and the like apply
/// without being named.
const CATEGORIES: [&[u8]; 4] = [b"Font", b"Pattern", b"ExtGState", b"XObject"];

/// How an object is used where it is referenced.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Use {
    /// As a picture: an `/XObject` entry, or an image's `/SMask`, `/Mask` or alternate.
    Picture,
    /// As an `/XObject` dictionary: its entries are pictures or forms.
    Entries,
    Other,
}

/// A category taken out of the resources at `at`: a resources object, or the page they are inline in.
struct Taken {
    at: ObjRef,
    page: ObjRef,
    category: &'static [u8],
    value: Object,
}

/// What [`written_names`] found.
struct Written {
    names: HashSet<Vec<u8>>,
    /// The taken categories that something uses in another way too. In a damaged file one can be a comment,
    /// or the dictionary of its appearances, whose own keys nothing names.
    other_use: HashSet<ObjRef>,
}

/// Change the resources at `at`, inline in `page` when the two are the same object.
fn edit(doc: &mut Document, at: ObjRef, page: ObjRef, change: impl FnOnce(&mut Dict)) -> Result<(), OrganizeError> {
    doc.update_dict(at, |d| {
        if at != page {
            change(d);
        } else if let Some(Object::Dict(res)) = d.get_mut(b"Resources") {
            change(res);
        }
    })?;
    Ok(())
}

/// Drop the fonts, patterns and graphics states that `pages` list and nothing `roots` lead to names,
/// the objects `apart` aside, and with `pictures` the images and forms too. Extract and Split leave those
/// to [`super::prune_unused_xobjects`]. Returns how many went. The form's `/DR` is not one of these
/// dictionaries: the import gives the part its own.
pub(crate) fn prune_unnamed(
    doc: &mut Document,
    pages: &[ObjRef],
    roots: Vec<Object>,
    apart: &[ObjRef],
    pictures: bool,
) -> Result<usize, OrganizeError> {
    let (mut taken, mut seen) = (Vec::new(), HashSet::new());
    for &page in pages {
        let Some(res) = doc.get(page).as_dict().and_then(|p| p.get(b"Resources").cloned()) else { continue };
        let at = res.as_ref().unwrap_or(page);
        if !seen.insert(at) {
            continue;
        }
        let Some(res) = doc.resolve(&res).as_dict().cloned() else { continue };
        for category in CATEGORIES {
            let Some(value) = res.get(category).cloned() else { continue };
            edit(doc, at, page, |r| drop(r.remove(category)))?;
            taken.push(Taken { at, page, category, value });
        }
    }
    let written = written_names(doc, &taken, roots, apart);
    let mut removed = 0;
    for Taken { at, page, category, mut value } in taken {
        if let Some(Written { names, other_use }) = written.as_ref().filter(|_| pictures || category != b"XObject") {
            match &mut value {
                Object::Ref(r) if other_use.contains(r) => {}
                Object::Ref(r) => doc.update_dict(*r, |d| removed += super::drop_unused(d, names))?,
                Object::Dict(d) => removed += super::drop_unused(d, names),
                _ => {}
            }
        }
        edit(doc, at, page, |r| r.set(category.to_vec(), value))?;
    }
    Ok(removed)
}

/// The names of the `taken` entries written in what `todo` leads to, and in what the entries so named
/// lead to, the objects `apart` aside. `None` when a stream can't be read whole.
fn written_names(doc: &Document, taken: &[Taken], todo: Vec<Object>, apart: &[ObjRef]) -> Option<Written> {
    let categories: HashSet<ObjRef> = taken.iter().filter_map(|t| t.value.as_ref()).collect();
    let mut other_use = HashSet::new();
    let mut held: HashMap<Vec<u8>, Vec<(Object, Use)>> = HashMap::new();
    for t in taken {
        let how = if t.category == b"XObject" { Use::Picture } else { Use::Other };
        for (name, entry) in doc.resolve(&t.value).as_dict().into_iter().flat_map(Dict::iter) {
            held.entry(name.clone()).or_default().push((entry.clone(), how));
        }
    }
    let wanted: HashSet<Vec<u8>> = held.keys().cloned().collect();
    let longest = wanted.iter().map(Vec::len).max().unwrap_or(0);
    let (mut written, mut budget) = (HashSet::new(), DecodeBudget::new(MAX_READ, 0));
    let mut seen: HashSet<(ObjRef, Use)> = apart.iter().map(|r| (*r, Use::Other)).collect();
    let mut todo: Vec<(Object, Use)> = todo.into_iter().map(|object| (object, Use::Other)).collect();
    while !held.is_empty()
        && let Some((object, how)) = todo.pop()
    {
        let object = match object {
            Object::Ref(r) if !seen.insert((r, how)) => continue,
            Object::Ref(r) => doc.get(r),
            direct => Arc::new(direct),
        };
        let mut found = HashSet::new();
        match &*object {
            // A field's or comment's `/DA` names its font. In UTF-16 its letters have a zero byte each;
            // in a string of bytes a zero ends the name.
            Object::String(s) => {
                let text: Vec<u8> = s.bytes.iter().copied().filter(|b| *b != 0).collect();
                find_names(&text, &wanted, longest, &mut found);
                find_names(&s.bytes, &wanted, longest, &mut found);
            }
            Object::Array(a) => {
                other_use.extend(a.iter().filter_map(Object::as_ref).filter(|r| categories.contains(r)));
                todo.extend(a.iter().map(|v| (v.clone(), how)));
            }
            Object::Ref(r) => {
                other_use.extend(categories.get(r));
                todo.push((Object::Ref(*r), how));
            }
            Object::Stream(s) => {
                let image = s.dict.get(b"Subtype").is_some_and(|t| doc.resolve(t).as_name() == Some(b"Image"));
                if how != Use::Picture || !image {
                    find_names(&budget.decode_strict(doc, s).ok()?, &wanted, longest, &mut found);
                }
            }
            _ => {}
        }
        for (key, value) in object.as_dict().into_iter().flat_map(Dict::iter) {
            if !CATEGORIES.contains(&key.as_slice()) {
                other_use.extend(value.as_ref().filter(|r| categories.contains(r)));
            }
            let how = match (how, key.as_slice()) {
                (Use::Entries, _) | (_, b"SMask" | b"Mask" | b"Image") => Use::Picture,
                (_, b"XObject") => Use::Entries,
                _ => Use::Other,
            };
            todo.push((value.clone(), how));
        }
        for name in found {
            todo.extend(held.remove(&name).unwrap_or_default());
            written.insert(name);
        }
    }
    Some(Written { names: written, other_use })
}
