//! The character lists of a composite font: its `/ToUnicode` map, its CIDFont's `/W` widths,
//! `/CIDSet` and `/CIDToGIDMap`. Only fonts with the encoding Identity-H or Identity-V, whose two-byte codes are the
//! CIDs; another encoding, vertical metrics (`/W2`) and a CIDFont written in place stay as they are.

use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{CosError, Dict, Document, ObjRef, Object, Stream};

/// The CIDs shown before and after an apply. CID 0, `.notdef`, is in every font and counts as shown.
pub(super) type Shown = (HashSet<u32>, HashSet<u32>);

/// Whether `font` is a composite font whose codes are two bytes and equal its CIDs.
pub(crate) fn two_byte(doc: &Document, font: &Dict) -> bool {
    let name = |key: &[u8]| font.get(key).map(|o| doc.resolve(o)).and_then(|o| o.as_name().map(<[u8]>::to_vec));
    name(b"Subtype").as_deref() == Some(b"Type0") && matches!(name(b"Encoding").as_deref(), Some(b"Identity-H" | b"Identity-V"))
}

/// Whether `font` is written in place, not a reference to one, and is a composite font or has a
/// descriptor. Its text has no font object to be listed under, but other fonts can share its CIDFont or
/// its embedded program.
pub(crate) fn placed(font: &Object) -> bool {
    font.as_dict().is_some_and(|d| d.contains(b"DescendantFonts") || d.contains(b"FontDescriptor"))
}

/// The CIDFont object of the composite font `font`.
pub(super) fn cid_font(doc: &Document, font: ObjRef) -> Option<ObjRef> {
    let kids = doc.get(font).as_dict()?.get(b"DescendantFonts").cloned()?;
    doc.resolve(&kids).as_array()?.first()?.as_ref().map(|cid| super::object_of(doc, cid))
}

/// Take the codes shown `before` and nowhere `after` out of the lists of the composite fonts. A
/// CIDFont is judged by all the fonts over it that show text, and left alone when one of them is in
/// `fields` or has another encoding.
pub(super) fn prune(
    doc: &mut Document,
    before: &HashMap<ObjRef, HashSet<u32>>,
    after: &HashMap<ObjRef, HashSet<u32>>,
    fields: &HashSet<ObjRef>,
) -> Result<(), CosError> {
    // `None` for a CIDFont that is left alone.
    let mut cid_fonts: HashMap<ObjRef, Option<Shown>> = HashMap::new();
    let nothing = HashSet::new();
    for font in before.keys().chain(fields) {
        let Some(cid) = cid_font(doc, *font) else { continue };
        let known = !fields.contains(font) && doc.get(*font).as_dict().is_some_and(|d| two_byte(doc, d));
        let shown = cid_fonts.entry(cid).or_insert_with(|| Some((HashSet::from([0]), HashSet::from([0]))));
        match shown {
            Some((was, is)) if known => {
                was.extend(before.get(font).unwrap_or(&nothing));
                is.extend(after.get(font).unwrap_or(&nothing));
            }
            _ => *shown = None,
        }
    }
    super::outlines::prune(doc, before.keys().chain(fields), &cid_fonts)?;
    for font in before.keys() {
        let Some(Some((was, is))) = cid_font(doc, *font).and_then(|cid| cid_fonts.get(&cid)) else { continue };
        let map = doc.get(*font).as_dict().and_then(|d| d.get(b"ToUnicode").cloned());
        if let Some(map) = map.and_then(|m| super::map_without(doc, &m, 2, was, &was.difference(is).copied().collect())) {
            let map = doc.add(Object::Stream(Stream::flate(Dict::new(), &map)));
            doc.update_dict(*font, |f| f.set(b"ToUnicode".to_vec(), Object::Ref(map)))?;
        }
    }
    for (cid, shown) in cid_fonts {
        let Some((was, is)) = shown.filter(|(was, is)| was != is) else { continue };
        let Some(d) = doc.get(cid).as_dict().cloned() else { continue };
        let widths = d.get(b"W").and_then(|w| doc.resolve(w).as_array().cloned());
        if let Some(widths) = widths.and_then(|w| widths_of(doc, &w, &was, &is)) {
            doc.update_dict(cid, |f| f.set(b"W".to_vec(), Object::Array(widths)))?;
        }
        if let Some(gids) = d.get(b"CIDToGIDMap").and_then(|map| gids_of(doc, map, &was, &is)) {
            let gids = doc.add(Object::Stream(Stream::flate(Dict::new(), &gids)));
            doc.update_dict(cid, |f| f.set(b"CIDToGIDMap".to_vec(), Object::Ref(gids)))?;
        }
        // Another CIDFont may share the descriptor, so this one gets its own.
        let descriptor = d.get(b"FontDescriptor").and_then(|r| doc.resolve(r).as_dict().cloned());
        if let Some(mut descriptor) = descriptor
            && let Some(set) = descriptor.get(b"CIDSet").and_then(|s| set_of(doc, s, &was, &is))
        {
            let set = doc.add(Object::Stream(Stream::flate(Dict::new(), &set)));
            descriptor.set(b"CIDSet".to_vec(), Object::Ref(set));
            let descriptor = doc.add(Object::Dict(descriptor));
            doc.update_dict(cid, |f| f.set(b"FontDescriptor".to_vec(), Object::Ref(descriptor)))?;
        }
    }
    Ok(())
}

/// The `/W` array `widths` with only the CIDs in `is`; `None` when it can't be read, or lists a CID
/// that wasn't shown: a gap in it would then point the dropped ones out.
fn widths_of(doc: &Document, widths: &[Object], was: &HashSet<u32>, is: &HashSet<u32>) -> Option<Vec<Object>> {
    let cid = |o: &Object| doc.resolve(o).as_int().and_then(|n| u32::try_from(n).ok());
    let (mut out, mut next): (Vec<Object>, Option<u32>) = (Vec::new(), None);
    let mut keep = |cid: u32, width: &Object| {
        if !was.contains(&cid) {
            return None;
        }
        if is.contains(&cid) {
            match out.last_mut() {
                Some(Object::Array(run)) if next == Some(cid) => run.push(width.clone()),
                _ => out.extend([Object::Int(i64::from(cid)), Object::Array(vec![width.clone()])]),
            }
            next = cid.checked_add(1);
        }
        Some(())
    };
    let mut rest = widths.iter();
    while let Some(first) = rest.next() {
        let first = cid(first)?;
        let second = doc.resolve(rest.next()?);
        if let Some(run) = second.as_array() {
            for (cid, width) in (first..).zip(run) {
                keep(cid, width)?;
            }
        } else {
            let width = rest.next()?;
            // Ends at the first CID that wasn't shown, so a wide range costs no more than that.
            for cid in first..=cid(&second)? {
                keep(cid, width)?;
            }
        }
    }
    Some(out)
}

/// The `/CIDToGIDMap` glyphs of only the CIDs in `is`, 0 for the others; `None` as for [`widths_of`].
fn gids_of(doc: &Document, map: &Object, was: &HashSet<u32>, is: &HashSet<u32>) -> Option<Vec<u8>> {
    let Object::Stream(map) = &*doc.resolve(map) else { return None };
    let mut gids = super::undamaged(doc, map)?;
    for (cid, gid) in (0u32..).zip(gids.as_chunks_mut::<2>().0).filter(|(_, gid)| **gid != [0; 2]) {
        if !was.contains(&cid) {
            return None;
        }
        if !is.contains(&cid) {
            *gid = [0; 2];
        }
    }
    Some(gids)
}

/// The `/CIDSet` bits with only the CIDs in `is`; `None` as for [`widths_of`].
fn set_of(doc: &Document, set: &Object, was: &HashSet<u32>, is: &HashSet<u32>) -> Option<Vec<u8>> {
    let Object::Stream(set) = &*doc.resolve(set) else { return None };
    let mut bits = super::undamaged(doc, set)?;
    for (byte, first) in bits.iter_mut().zip((0u32..).step_by(8)) {
        for bit in (0..8).filter(|bit| *byte & (0x80 >> bit) != 0).collect::<Vec<u32>>() {
            let cid = first.checked_add(bit)?;
            if !was.contains(&cid) {
                return None;
            }
            if !is.contains(&cid) {
                *byte &= !(0x80 >> bit);
            }
        }
    }
    bits.truncate(bits.iter().rposition(|b| *b != 0).map_or(0, |last| last + 1));
    Some(bits)
}
