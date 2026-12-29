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
pub(crate) use composite::two_byte;

/// The codes shown before and after an apply.
type Shown = (HashSet<u32>, HashSet<u32>);

/// After an apply: take the codes `before` lists and the document shows nowhere now out of their
/// fonts' lists.
pub(crate) fn prune(doc: &mut Document, before: Option<HashMap<ObjRef, HashSet<u32>>>) -> Result<(), CosError> {
    let Some(before) = before.filter(|b| !b.is_empty()) else { return Ok(()) };
    let Some(after) = crate::type3::shown_codes(doc) else { return Ok(()) };
    let Some(fields) = form_fonts(doc) else { return Ok(()) };
    let mut cid_fonts = composite::shown(doc, &before, &after, &fields);
    // The programs first: they are read with the `/CIDToGIDMap`s as they were, and say which CIDs in the
    // lists are of parts of glyphs.
    outlines::prune(doc, before.keys().chain(&fields), &mut cid_fonts)?;
    maps(doc, &before, &after, &fields, &cid_fonts);
    composite::prune(doc, cid_fonts)?;
    for (font, mut shown) in before {
        let gone: HashSet<u32> = shown.iter().copied().filter(|c| !after.get(&font).is_some_and(|a| a.contains(c))).collect();
        if !gone.is_empty() && !fields.contains(&font) && is_simple(doc, font) {
            shown.insert(u32::from(b' '));
            widths(doc, font, &shown, &gone)?;
        }
    }
    Ok(())
}

/// The codes of a `/ToUnicode` map, from the fonts that use it.
#[derive(Default)]
struct Codes {
    /// How many bytes each has.
    bytes: usize,
    /// Those the map can list without being a whole font's.
    known: HashSet<u32>,
    was: HashSet<u32>,
    is: HashSet<u32>,
}

/// The `/ToUnicode` maps. Each loses the codes that none of the fonts using it shows any more, and is
/// left alone when one of these can't be judged. The map of one composite font can also list what the
/// others over its CIDFont show. A map is changed in place, so that a font no text uses can't keep the
/// old one in the file.
fn maps(
    doc: &mut Document,
    before: &HashMap<ObjRef, HashSet<u32>>,
    after: &HashMap<ObjRef, HashSet<u32>>,
    fields: &HashSet<ObjRef>,
    cid_fonts: &HashMap<ObjRef, Option<Shown>>,
) {
    let mut maps: HashMap<ObjRef, Option<Codes>> = HashMap::new();
    let nothing = HashSet::new();
    for font in before.keys().chain(fields) {
        let Some(map) = doc.get(*font).as_dict().and_then(|d| d.reference(b"ToUnicode")) else { continue };
        let (was, is) = (before.get(font).unwrap_or(&nothing), after.get(font).unwrap_or(&nothing));
        let shown = if is_simple(doc, *font) {
            (!fields.contains(font)).then_some((1, was, is))
        } else {
            composite::cid_font(doc, *font).and_then(|cid| cid_fonts.get(&cid)?.as_ref()).map(|(was, is)| (2, was, is))
        };
        let codes = maps.entry(object_of(doc, map)).or_insert_with(|| Some(Codes::default()));
        match (codes.as_mut(), shown) {
            (Some(codes), Some((bytes, all_were, all_are))) if [0, bytes].contains(&codes.bytes) => {
                codes.bytes = bytes;
                codes.known.extend(all_were);
                codes.was.extend(was.iter().chain(all_were.difference(all_are)));
                codes.is.extend(is);
            }
            _ => *codes = None,
        }
    }
    for (map, codes) in maps {
        let Some(mut codes) = codes else { continue };
        // A space, or CID 0 (`.notdef`), counts as shown.
        let blank = if codes.bytes == 1 { u32::from(b' ') } else { 0 };
        codes.known.insert(blank);
        codes.is.insert(blank);
        let gone = codes.was.difference(&codes.is).copied().collect();
        if let Some(data) = map_without(doc, map, codes.bytes, &codes.known, &gone) {
            doc.set(map, Object::Stream(Stream::flate(Dict::new(), &data)));
        }
    }
}

/// The data of the `/ToUnicode` map `map`, of codes of `bytes` bytes, without `gone`
/// ([`to_unicode_without`]). One built on another (`/UseCMap`) can't be written again without its base:
/// it stays.
fn map_without(doc: &Document, map: ObjRef, bytes: usize, known: &HashSet<u32>, gone: &HashSet<u32>) -> Option<Vec<u8>> {
    match &*doc.get(map) {
        Object::Stream(s) if !s.dict.contains(b"UseCMap") => to_unicode_without(&undamaged(doc, s)?, bytes, known, gone),
        _ => None,
    }
}

/// The decoded data of `stream`; `None` when it is damaged: written back, what can be read of it would
/// lose the rest.
fn undamaged(doc: &Document, stream: &Stream) -> Option<Vec<u8>> {
    DecodeBudget::page().decode_strict(doc, stream).ok()
}

/// Whether `font` is a simple font other than a Type 3 font.
fn is_simple(doc: &Document, font: ObjRef) -> bool {
    let subtype = doc.get(font).as_dict().and_then(|d| crate::subtype(doc, d));
    matches!(subtype.as_deref(), Some(b"Type1" | b"TrueType" | b"MMType1"))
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
    if dict.iter().any(|(_, font)| placed(doc, font)) {
        return None;
    }
    Some(dict.iter().filter_map(|(_, v)| v.as_ref()).map(|font| object_of(doc, font)).collect())
}

/// The object `object` finally names: an object can be nothing but a reference to another, and a font
/// named both ways is one font.
pub(crate) fn object_of(doc: &Document, object: ObjRef) -> ObjRef {
    (0..32).fold(object, |object, _| doc.get(object).as_ref().as_ref().unwrap_or(object))
}

/// Whether `font` is written in place, not a reference to one, and is a Type 3 font, a composite font or
/// has a `/ToUnicode` map or a descriptor. Its text has no font object to be listed under, but other fonts
/// can share its map, its CIDFont or its embedded program.
pub(crate) fn placed(doc: &Document, font: &Object) -> bool {
    let shares = |d: &Dict| [&b"ToUnicode"[..], b"DescendantFonts", b"FontDescriptor"].iter().any(|key| d.contains(key));
    font.as_dict().is_some_and(|d| shares(d) || crate::subtype(doc, d).as_deref() == Some(b"Type3"))
}

/// The simple font `font` loses `gone` from its `/Widths` (set to 0), when it names no code but `shown`.
fn widths(doc: &mut Document, font: ObjRef, shown: &HashSet<u32>, gone: &HashSet<u32>) -> Result<(), CosError> {
    let Some(d) = doc.get(font).as_dict().cloned() else { return Ok(()) };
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
