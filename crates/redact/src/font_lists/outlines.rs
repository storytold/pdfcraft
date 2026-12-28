//! The glyph outlines of the TrueType programs under composite fonts. Judged by every font that uses
//! the program: one [`super::composite`] can't judge, a simple font or one a form field writes with
//! leaves it as it was. So does one whose `/ToUnicode` map gives no text for what it still shows, as a
//! reader may then take it from the program's `cmap`, which goes, and one with an encoding other than
//! Identity-H, for which PdfCraft's editor can't make a new `cmap`. Other programs (CFF, Type 1) stay as
//! they are.

use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{CosError, Dict, Document, ObjRef, Object, Stream};
use pdfcraft_fonts::pdf::Metrics;
use pdfcraft_fonts::subset::without_glyphs;

use super::Shown;
use super::composite::cid_font;

/// Take the glyphs only the removed text showed out of the programs of `fonts`, all the fonts that show
/// text or that a form field writes with. `cid_fonts` has the CIDs shown of each CIDFont, `None` for
/// one that can't be judged.
pub(super) fn prune<'a>(
    doc: &mut Document,
    fonts: impl Iterator<Item = &'a ObjRef>,
    cid_fonts: &HashMap<ObjRef, Option<Shown>>,
) -> Result<(), CosError> {
    // Of each program: the glyphs shown before and after, `None` when it is left alone.
    let mut programs: HashMap<ObjRef, Option<Shown>> = HashMap::new();
    for font in fonts {
        let (program, others) = programs_of(doc, *font);
        for other in others {
            programs.insert(other, None);
        }
        let Some(program) = program else { continue };
        let judged = cid_font(doc, *font)
            .and_then(|cid| Some((cid, cid_fonts.get(&cid)?.as_ref()?)))
            .filter(|(_, (_, is))| doc.get(*font).as_dict().is_some_and(|d| horizontal(doc, d) && has_text(doc, d, is)));
        let glyphs = judged.and_then(|(cid, (was, is))| Some((glyphs_of(doc, cid, was)?, glyphs_of(doc, cid, is)?)));
        let known = programs.entry(program).or_insert_with(|| Some(Default::default()));
        match (known.as_mut(), glyphs) {
            (Some((was, is)), Some((before, after))) => {
                was.extend(before);
                is.extend(after);
            }
            _ => *known = None,
        }
    }
    for (program, glyphs) in programs {
        let Some((was, is)) = glyphs.filter(|(was, is)| was != is) else { continue };
        let Object::Stream(s) = &*doc.get(program) else { continue };
        let Some(data) = super::undamaged(doc, s).and_then(|data| without_glyphs(&data, &was, &is)) else { continue };
        let length: Dict = [(b"Length1".to_vec(), Object::Int(i64::try_from(data.len()).unwrap_or(i64::MAX)))].into_iter().collect();
        doc.set(program, Object::Stream(Stream::flate(length, &data)));
    }
    Ok(())
}

/// Whether the encoding of `font` is Identity-H.
fn horizontal(doc: &Document, font: &Dict) -> bool {
    font.get(b"Encoding").is_some_and(|name| doc.resolve(name).as_name() == Some(b"Identity-H".as_slice()))
}

/// Whether the `/ToUnicode` map of `font` gives a text for one of the CIDs `is` at least, if there are any
/// but `.notdef`.
fn has_text(doc: &Document, font: &Dict, is: &HashSet<u32>) -> bool {
    let metrics = Metrics::from_dict(doc, font);
    let mut shown = is.iter().filter(|cid| **cid != 0).peekable();
    font.contains(b"ToUnicode") && (shown.peek().is_none() || shown.any(|cid| metrics.text_of(*cid).is_some()))
}

/// The `/FontFile2` object of `font`, or of the CIDFont under it, and those it names as programs of another
/// kind.
fn programs_of(doc: &Document, font: ObjRef) -> (Option<ObjRef>, Vec<ObjRef>) {
    let font = doc.get(font);
    let Some(font) = font.as_dict() else { return Default::default() };
    let under = font.get(b"DescendantFonts").and_then(|kids| doc.resolve(kids).as_array()?.first().map(|kid| doc.resolve(kid)));
    let holder = under.as_deref().and_then(Object::as_dict).unwrap_or(font);
    let Some(descriptor) = holder.get(b"FontDescriptor").map(|d| doc.resolve(d)) else { return Default::default() };
    let program = |key: &[u8]| descriptor.as_dict()?.get(key)?.as_ref().map(|program| super::object_of(doc, program));
    (program(b"FontFile2"), [&b"FontFile"[..], b"FontFile3"].into_iter().filter_map(program).collect())
}

/// The glyphs of the CIDs `cids` of the CIDFont `font`, by its `/CIDToGIDMap`; `None` when that can't be read.
fn glyphs_of(doc: &Document, font: ObjRef, cids: &HashSet<u32>) -> Option<HashSet<u32>> {
    let map = doc.get(font).as_dict()?.get(b"CIDToGIDMap").map(|m| doc.resolve(m));
    match map.as_deref() {
        None => Some(cids.clone()),
        Some(Object::Name(name)) if name == b"Identity" => Some(cids.clone()),
        Some(Object::Stream(s)) => {
            let map = super::undamaged(doc, s)?;
            let glyph = |cid: &u32| map.as_chunks::<2>().0.get(*cid as usize).map_or(0, |pair| u32::from(u16::from_be_bytes(*pair)));
            Some(cids.iter().map(glyph).collect())
        }
        Some(_) => None,
    }
}
