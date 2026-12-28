//! A simple font's lists of the characters it shows, after Apply Redactions. The `/ToUnicode`
//! map and the `/Widths` array list the characters a font's text uses, so after that text is gone
//! they would still say which characters it had. What the document shows is read before the apply
//! ([`crate::type3::shown_codes`]) and, in [`prune`], after it: a code shown before and nowhere
//! after leaves its font's map and gets a width of 0.
//!
//! A list that also names characters the document never showed (a whole font's) says nothing about
//! the removed text, and gaps in it would: it is left as it was. A space counts as shown.
//!
//! Left as they were: form field fonts (`/AcroForm /DR`), and all fonts when the document has hidden
//! page templates or anything can't be read.
//! A subset's `/CharSet` stays too. Composite fonts are in [`composite`], and the glyph outlines of their
//! TrueType programs in [`outlines`]; a simple font's program stays.

use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{CosError, DecodeBudget, Dict, Document, ObjRef, Object, Stream};
use pdfcraft_fonts::pdf::to_unicode_without;

mod composite;
mod outlines;
pub(crate) use composite::{placed, two_byte};

/// After an apply: take the codes `before` lists and the document shows nowhere now out of their
/// fonts' lists.
pub(crate) fn prune(doc: &mut Document, before: Option<HashMap<ObjRef, HashSet<u32>>>) -> Result<(), CosError> {
    let Some(before) = before.filter(|b| !b.is_empty()) else { return Ok(()) };
    let Some(after) = crate::type3::shown_codes(doc) else { return Ok(()) };
    let Some(fields) = form_fonts(doc) else { return Ok(()) };
    composite::prune(doc, &before, &after, &fields)?;
    for (font, mut shown) in before {
        let gone: HashSet<u32> = shown.iter().copied().filter(|c| !after.get(&font).is_some_and(|a| a.contains(c))).collect();
        if !gone.is_empty() && !fields.contains(&font) {
            shown.insert(u32::from(b' '));
            simple_font(doc, font, &shown, &gone)?;
        }
    }
    Ok(())
}

/// The fonts in `/AcroForm /DR`: form fields write new text with them. `None` when the document
/// has hidden page templates (`/Names /Templates`): a form can show their pages later, and they
/// are out of the page tree the scan reads. Also `None` when the catalog, `/Names`, `/AcroForm`,
/// `/DR` or its `/Font` is there but can't be read as a dictionary, or has a font written in
/// place that could share its lists or its program ([`placed`]).
fn form_fonts(doc: &Document) -> Option<HashSet<ObjRef>> {
    let mut dict = doc.get(doc.root()?).as_dict()?.clone();
    if dict.get(b"Names").is_some_and(|n| doc.resolve(n).as_dict().is_none_or(|n| n.contains(b"Templates"))) {
        return None;
    }
    for key in [&b"AcroForm"[..], b"DR", b"Font"] {
        let Some(entry) = dict.get(key) else { return Some(HashSet::new()) };
        dict = doc.resolve(entry).as_dict()?.clone();
    }
    if dict.iter().any(|(_, font)| placed(font)) {
        return None;
    }
    Some(dict.iter().filter_map(|(_, v)| v.as_ref()).map(|font| object_of(doc, font)).collect())
}

/// The object `object` finally names: an object can be nothing but a reference to another, and a font
/// named both ways is one font.
pub(crate) fn object_of(doc: &Document, object: ObjRef) -> ObjRef {
    (0..32).fold(object, |object, _| doc.get(object).as_ref().as_ref().unwrap_or(object))
}

/// The `/ToUnicode` map `map`, of codes of `bytes` bytes, without `gone` ([`to_unicode_without`]).
/// One built on another (`/UseCMap`) can't be written again without its base: it stays.
fn map_without(doc: &Document, map: &Object, bytes: usize, shown: &HashSet<u32>, gone: &HashSet<u32>) -> Option<Vec<u8>> {
    match &*doc.resolve(map) {
        Object::Stream(s) if !s.dict.contains(b"UseCMap") => to_unicode_without(&undamaged(doc, s)?, bytes, shown, gone),
        _ => None,
    }
}

/// The decoded data of `stream`; `None` when it is damaged: written back, what can be read of it would
/// lose the rest.
fn undamaged(doc: &Document, stream: &Stream) -> Option<Vec<u8>> {
    DecodeBudget::page().decode_strict(doc, stream).ok()
}

/// A simple font loses `gone` from its `/ToUnicode` map (written as a new object, since another
/// font may share it) and from its `/Widths` (set to 0), each only when it names no code but `shown`.
fn simple_font(doc: &mut Document, font: ObjRef, shown: &HashSet<u32>, gone: &HashSet<u32>) -> Result<(), CosError> {
    let Some(d) = doc.get(font).as_dict().cloned() else { return Ok(()) };
    let subtype = d.get(b"Subtype").map(|s| doc.resolve(s));
    if !matches!(subtype.as_deref().and_then(Object::as_name), Some(b"Type1" | b"TrueType" | b"MMType1")) {
        return Ok(());
    }
    if let Some(map) = d.get(b"ToUnicode").and_then(|map| map_without(doc, map, 1, shown, gone)) {
        let map = doc.add(Object::Stream(Stream::flate(Dict::new(), &map)));
        doc.update_dict(font, |f| f.set(b"ToUnicode".to_vec(), Object::Ref(map)))?;
    }
    let first = d.get(b"FirstChar").and_then(|f| doc.resolve(f).as_int()).unwrap_or(0);
    let code_of = |i: usize| i64::try_from(i).ok().and_then(|i| u32::try_from(i.checked_add(first)?).ok());
    let only_shown = |widths: &Vec<Object>| {
        let listed = |w: &Object| doc.resolve(w).as_f64() != Some(0.0);
        widths.iter().enumerate().all(|(i, w)| !listed(w) || code_of(i).is_some_and(|c| shown.contains(&c)))
    };
    if let Some(mut widths) = d.get(b"Widths").and_then(|w| doc.resolve(w).as_array().cloned()).filter(only_shown) {
        for code in gone {
            let at = i64::from(*code).checked_sub(first).and_then(|i| usize::try_from(i).ok());
            if let Some(slot) = at.and_then(|i| widths.get_mut(i)) {
                *slot = Object::Int(0);
            }
        }
        doc.update_dict(font, |f| f.set(b"Widths".to_vec(), Object::Array(widths)))?;
    }
    Ok(())
}
