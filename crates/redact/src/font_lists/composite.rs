//! The character lists of a composite font's CIDFont: its `/W` widths and `/W2` vertical metrics,
//! `/CIDSet` and `/CIDToGIDMap`. Only fonts with the encoding Identity-H or Identity-V, whose two-byte
//! codes are the CIDs; another encoding and a CIDFont written in place stay as they are.

use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{CosError, Dict, Document, ObjRef, Object, Stream};

use super::Shown;

/// Whether `font` is a composite font whose codes are two bytes and equal its CIDs.
pub(crate) fn two_byte(doc: &Document, font: &Dict) -> bool {
    let name = |key: &[u8]| font.get(key).map(|o| doc.resolve(o)).and_then(|o| o.as_name().map(<[u8]>::to_vec));
    name(b"Subtype").as_deref() == Some(b"Type0") && matches!(name(b"Encoding").as_deref(), Some(b"Identity-H" | b"Identity-V"))
}

/// The CIDFont object of the composite font `font`.
pub(super) fn cid_font(doc: &Document, font: ObjRef) -> Option<ObjRef> {
    let kids = doc.get(font).as_dict()?.get(b"DescendantFonts").cloned()?;
    doc.resolve(&kids).as_array()?.first()?.as_ref().map(|cid| super::object_of(doc, cid))
}

/// The CIDs shown before and after an apply, of each CIDFont: by all the fonts over it that show text.
/// `None` for one that is left alone, as one of these fonts is in `fields` or has another encoding.
/// CID 0, `.notdef`, is in every font and counts as shown.
pub(super) fn shown(
    doc: &Document,
    before: &HashMap<ObjRef, HashSet<u32>>,
    after: &HashMap<ObjRef, HashSet<u32>>,
    fields: &HashSet<ObjRef>,
) -> HashMap<ObjRef, Option<Shown>> {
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
    cid_fonts
}

/// Take the CIDs that were shown and no longer are out of the lists of the CIDFonts ([`shown`]).
pub(super) fn prune(doc: &mut Document, cid_fonts: HashMap<ObjRef, Option<Shown>>) -> Result<(), CosError> {
    for (cid, shown) in cid_fonts {
        let Some((was, is)) = shown.filter(|(was, is)| was != is) else { continue };
        let Some(d) = doc.get(cid).as_dict().cloned() else { continue };
        for (key, each) in [(&b"W"[..], 1), (b"W2", 3)] {
            let list = d.get(key).and_then(|w| doc.resolve(w).as_array().cloned());
            if let Some(list) = list.and_then(|w| metrics_of(doc, &w, each, &was, &is)) {
                doc.update_dict(cid, |f| f.set(key.to_vec(), Object::Array(list)))?;
            }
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

/// The `/W` or `/W2` array `list`, with `each` numbers for a CID, with only the CIDs in `is`; `None` when it
/// can't be read, lists a CID that wasn't shown (a gap in it would then point the dropped ones out), or lists
/// one twice: which of the two a reader takes depends on how they are written.
fn metrics_of(doc: &Document, list: &[Object], each: usize, was: &HashSet<u32>, is: &HashSet<u32>) -> Option<Vec<Object>> {
    let cid = |o: &Object| doc.resolve(o).as_int().and_then(|n| u32::try_from(n).ok());
    let number = |o: &Object| doc.resolve(o).as_f64().is_some();
    let (mut out, mut next, mut listed): (Vec<Object>, Option<u32>, HashSet<u32>) = Default::default();
    let mut keep = |cid: u32, metrics: &[Object]| {
        if !was.contains(&cid) || !listed.insert(cid) || metrics.len() != each || !metrics.iter().all(number) {
            return None;
        }
        if is.contains(&cid) {
            match out.last_mut() {
                Some(Object::Array(run)) if next == Some(cid) => run.extend_from_slice(metrics),
                _ => out.extend([Object::Int(i64::from(cid)), Object::Array(metrics.to_vec())]),
            }
            next = cid.checked_add(1);
        }
        Some(())
    };
    let mut rest = list;
    while let [first, second, after @ ..] = rest {
        let (first, second) = (cid(first)?, doc.resolve(second));
        if let Some(run) = second.as_array() {
            for (cid, metrics) in (first..).zip(run.chunks(each)) {
                keep(cid, metrics)?;
            }
            rest = after;
        } else {
            let (metrics, after) = after.split_at_checked(each)?;
            // Ends at the first CID that wasn't shown or is listed already, so a wide range costs no more
            // than that.
            let last = cid(&second).filter(|last| first <= *last)?;
            for cid in first..=last {
                keep(cid, metrics)?;
            }
            rest = after;
        }
    }
    rest.is_empty().then_some(out)
}

/// The `/CIDToGIDMap` glyphs of only the CIDs in `is`, 0 for the others; `None` as for [`metrics_of`].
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

/// The `/CIDSet` bits with only the CIDs in `is`; `None` as for [`metrics_of`].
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
