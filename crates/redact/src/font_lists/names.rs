//! The glyph names a simple font lists, after Apply Redactions: the `/Differences` of its `/Encoding`. They
//! name the characters the font's text uses, as the lists in [`super`] do. The names of codes shown before
//! and nowhere after leave it. A list with a name that no shown code has is a whole font's, and stays as it
//! was. So does the `/CharSet` of a Type 1 subset: it lists the glyphs of the font program, and that stays
//! (PDF/A-2 asks for all of them in it).

use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{CosError, Dict, Document, ObjRef, Object};

use super::{Shown, is_simple, object_of};

/// Where the encoding of a font is: an object, and its key there when it is written in the font.
type Place = (ObjRef, Option<&'static [u8]>);

/// Take the names of the codes shown `before` and nowhere `after` out of the encodings. One that a font in
/// `fields` uses too is left alone.
pub(super) fn prune(
    doc: &mut Document,
    before: &HashMap<ObjRef, HashSet<u32>>,
    after: &HashMap<ObjRef, HashSet<u32>>,
    fields: &HashSet<ObjRef>,
) -> Result<(), CosError> {
    // What all the fonts over an encoding show; `None` when one of them can't be judged.
    let mut encodings: HashMap<Place, Option<Shown>> = HashMap::new();
    let nothing = HashSet::new();
    for font in before.keys().chain(fields) {
        let Some(place) = place(doc, *font) else { continue };
        let known = !fields.contains(font) && is_simple(doc, *font);
        let shown = encodings.entry(place).or_insert_with(|| Some(Default::default()));
        match shown {
            Some((was, is)) if known => {
                was.extend(before.get(font).unwrap_or(&nothing));
                is.extend(after.get(font).unwrap_or(&nothing));
            }
            _ => *shown = None,
        }
    }
    for (place, shown) in encodings {
        let Some((was, is)) = shown else { continue };
        if let Some(list) = dict_at(doc, place).and_then(|d| differences(doc, &d, &was, &is)) {
            write(doc, place, list)?;
        }
    }
    Ok(())
}

/// A name that says nothing about the text.
fn blank(name: &[u8]) -> bool {
    matches!(name, b".notdef" | b"space")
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

/// Where the encoding of `font` is, when that is a dictionary.
fn place(doc: &Document, font: ObjRef) -> Option<Place> {
    match doc.get(font).as_dict()?.get(b"Encoding")? {
        Object::Ref(object) => Some((object_of(doc, *object), None)),
        Object::Dict(_) => Some((font, Some(b"Encoding"))),
        _ => None,
    }
}

fn dict_at(doc: &Document, (object, within): Place) -> Option<Dict> {
    let object = doc.get(object);
    let dict = object.as_dict()?;
    within.map_or(Some(dict), |key| dict.get(key)?.as_dict()).cloned()
}

fn write(doc: &mut Document, (object, within): Place, differences: Object) -> Result<(), CosError> {
    doc.update_dict(object, |dict| {
        let dict = match within {
            Some(key) => dict.get_mut(key).and_then(Object::as_dict_mut),
            None => Some(dict),
        };
        if let Some(dict) = dict {
            dict.set(b"Differences".to_vec(), differences);
        }
    })
}
