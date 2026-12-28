//! The glyph names a simple font lists, after Apply Redactions: the `/Differences` of its `/Encoding` and,
//! for a Type 1 subset, the `/CharSet` of its descriptor. Both name the characters the font's text uses,
//! as the lists in [`super`] do. The names only codes shown before and nowhere after have leave both. A
//! list with a name that no shown code has is a whole font's, and stays as it was.

use std::collections::{HashMap, HashSet, hash_map::Entry};
use std::hash::Hash;

use pdfcraft_cos::{CosError, Dict, Document, ObjRef, Object, PdfString};

use super::{is_simple, object_of};

/// What all the fonts over a list show before and after, as codes or as names. `None` when one of them
/// can't be judged.
type Judged<T> = Option<(HashSet<T>, HashSet<T>)>;

/// Where the dictionary under a key of a font is: an object, and that key when it is written in the font.
type Place = (ObjRef, Option<&'static [u8]>);

/// Take the names of the codes shown `before` and nowhere `after` out of the lists. One that a font in
/// `fields` uses too is left alone.
pub(super) fn prune(
    doc: &mut Document,
    before: &HashMap<ObjRef, HashSet<u32>>,
    after: &HashMap<ObjRef, HashSet<u32>>,
    fields: &HashSet<ObjRef>,
) -> Result<(), CosError> {
    let mut encodings: HashMap<Place, Judged<u32>> = HashMap::new();
    let mut sets: HashMap<Place, Judged<Vec<u8>>> = HashMap::new();
    for font in before.keys().chain(fields) {
        let codes = |shown: &HashMap<ObjRef, HashSet<u32>>| shown.get(font).cloned().unwrap_or_default();
        let shown = (!fields.contains(font) && is_simple(doc, *font)).then(|| (codes(before), codes(after)));
        if let Some(place) = place(doc, *font, b"FontDescriptor") {
            add(sets.entry(place), shown.as_ref().and_then(|(was, is)| names_of(doc, *font, was, is)));
        }
        if let Some(place) = place(doc, *font, b"Encoding") {
            add(encodings.entry(place), shown);
        }
    }
    for (place, names) in sets {
        let Some((was, is)) = names else { continue };
        if let Some(set) = dict_at(doc, place).and_then(|d| char_set(doc, &d, &was, &is)) {
            write(doc, place, b"CharSet", set)?;
        }
    }
    for (place, codes) in encodings {
        let Some((was, is)) = codes else { continue };
        if let Some(list) = dict_at(doc, place).and_then(|d| differences(doc, &d, &was, &is)) {
            write(doc, place, b"Differences", list)?;
        }
    }
    Ok(())
}

fn add<T: Eq + Hash>(entry: Entry<'_, Place, Judged<T>>, shown: Judged<T>) {
    let all = entry.or_insert_with(|| Some(Default::default()));
    match (all.as_mut(), shown) {
        (Some((was, is)), Some((before, after))) => {
            was.extend(before);
            is.extend(after);
        }
        _ => *all = None,
    }
}

/// The names the encoding of `font` gives to the codes `was` and `is`. `None` when one of them has its name
/// from the font program: it isn't in `/Differences`, and the encoding has no base.
fn names_of(doc: &Document, font: ObjRef, was: &HashSet<u32>, is: &HashSet<u32>) -> Judged<Vec<u8>> {
    let font = doc.get(font);
    let font = font.as_dict()?;
    let names = crate::type3::type3_code_to_glyph(doc, font).ok()?;
    if let Some(encoding) = doc.resolve(font.get(b"Encoding")?).as_dict().filter(|encoding| encoding.name(b"BaseEncoding").is_none()) {
        let named = named_codes(doc, encoding);
        if was.union(is).any(|code| !named.contains(code)) {
            return None;
        }
    }
    let of = |codes: &HashSet<u32>| codes.iter().filter_map(|c| names.get(*c as usize)?.clone()).collect();
    Some((of(was), of(is)))
}

/// The codes the `/Differences` of `encoding` name.
fn named_codes(doc: &Document, encoding: &Dict) -> HashSet<u32> {
    let list = encoding.get(b"Differences").map(|list| doc.resolve(list));
    let (mut named, mut code) = (HashSet::new(), 0u32);
    for item in list.as_deref().and_then(Object::as_array).into_iter().flatten() {
        match &*doc.resolve(item) {
            Object::Int(first) => code = u32::try_from(*first).unwrap_or(u32::MAX),
            _ => {
                named.insert(code);
                code = code.saturating_add(1);
            }
        }
    }
    named
}

/// A name that says nothing about the text.
fn blank(name: &[u8]) -> bool {
    matches!(name, b".notdef" | b"space")
}

/// The `/CharSet` of `descriptor` without the names that are in `was` and not in `is`; `None` when it
/// stays.
fn char_set(doc: &Document, descriptor: &Dict, was: &HashSet<Vec<u8>>, is: &HashSet<Vec<u8>>) -> Option<Object> {
    let set = doc.resolve(descriptor.get(b"CharSet")?);
    let (mut out, mut changed) = (Vec::new(), false);
    for name in set.as_string()?.bytes.split(|b| *b == b'/').map(<[u8]>::trim_ascii).filter(|n| !n.is_empty()) {
        if blank(name) || is.contains(name) {
            out.push(b'/');
            out.extend(name);
        } else if was.contains(name) {
            changed = true;
        } else {
            return None;
        }
    }
    changed.then(|| Object::String(PdfString::literal(out)))
}

/// The `/Differences` of `encoding` without the codes that are in `was` and not in `is`; `None` when it
/// stays.
fn differences(doc: &Document, encoding: &Dict, was: &HashSet<u32>, is: &HashSet<u32>) -> Option<Object> {
    let list = doc.resolve(encoding.get(b"Differences")?);
    let (mut out, mut changed) = (Vec::new(), false);
    // The code of the next name in the list, and the one the next name in `out` would have.
    let (mut code, mut follows) = (0u32, None);
    for item in list.as_array()? {
        match &*doc.resolve(item) {
            Object::Int(first) => code = u32::try_from(*first).ok()?,
            Object::Name(name) => {
                let next = code.checked_add(1)?;
                if blank(name) || is.contains(&code) {
                    if follows != Some(code) {
                        out.push(Object::Int(i64::from(code)));
                    }
                    out.push(Object::Name(name.clone()));
                    follows = Some(next);
                } else if was.contains(&code) {
                    changed = true;
                } else {
                    return None;
                }
                code = next;
            }
            _ => return None,
        }
    }
    changed.then_some(Object::Array(out))
}

/// Where the dictionary under `key` of `font` is.
fn place(doc: &Document, font: ObjRef, key: &'static [u8]) -> Option<Place> {
    match doc.get(font).as_dict()?.get(key)? {
        Object::Ref(object) => Some((object_of(doc, *object), None)),
        Object::Dict(_) => Some((font, Some(key))),
        _ => None,
    }
}

fn dict_at(doc: &Document, (object, within): Place) -> Option<Dict> {
    let object = doc.get(object);
    let dict = object.as_dict()?;
    within.map_or(Some(dict), |key| dict.get(key)?.as_dict()).cloned()
}

fn write(doc: &mut Document, (object, within): Place, key: &[u8], value: Object) -> Result<(), CosError> {
    doc.update_dict(object, |dict| {
        let dict = match within {
            Some(within) => dict.get_mut(within).and_then(Object::as_dict_mut),
            None => Some(dict),
        };
        if let Some(dict) = dict {
            dict.set(key.to_vec(), value);
        }
    })
}
