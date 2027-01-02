//! The glyph outlines of the TrueType programs under composite fonts. Judged by every font that uses
//! the program: one [`super::composite`] can't judge, a simple font or one a form field writes with
//! leaves it as it was. So does one whose `/ToUnicode` map gives no text for what it still shows, as a
//! reader may then take it from the program's `cmap`, which goes, and one with an encoding other than
//! Identity-H, for which PdfCraft's editor can't make a new `cmap`. Other programs (CFF, Type 1) stay as
//! they are. The `/CIDSet`s that list the glyphs of a program lose those that left it. The other lists of a
//! subset name the parts its glyphs are drawn with too, so once a program is written again these count as
//! shown.

use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{CosError, Dict, Document, ObjRef, Object, Stream};
use pdfcraft_fonts::pdf::Metrics;
use pdfcraft_fonts::subset::without_glyphs;

use super::Shown;
use super::composite::cid_font;

/// What the fonts over a program show: the glyphs before and after, and the CIDFonts that show them.
#[derive(Default)]
struct Program {
    was: HashSet<u32>,
    is: HashSet<u32>,
    fonts: HashSet<ObjRef>,
}

/// Take the glyphs only the removed text showed out of the programs of `fonts`, all the fonts that show
/// text or that a form field writes with. `cid_fonts` has the CIDs shown of each CIDFont, `None` for
/// one that can't be judged, and gets those of parts ([`parts`]).
pub(super) fn prune<'a>(
    doc: &mut Document,
    fonts: impl Iterator<Item = &'a ObjRef>,
    cid_fonts: &mut HashMap<ObjRef, Option<Shown>>,
) -> Result<(), CosError> {
    // `None` for a program that is left alone.
    let mut programs: HashMap<ObjRef, Option<Program>> = HashMap::new();
    for font in fonts {
        let (program, others) = programs_of(doc, *font);
        for other in others {
            programs.insert(other, None);
        }
        let Some(program) = program else { continue };
        let judged = cid_font(doc, *font)
            .and_then(|cid| Some((cid, cid_fonts.get(&cid)?.as_ref()?)))
            .filter(|(_, (_, is))| doc.get(*font).as_dict().is_some_and(|d| horizontal(doc, d) && has_text(doc, d, is)));
        let glyphs = judged.and_then(|(cid, shown)| Some((cid, shown, Gids::of(doc, cid)?)));
        let known = programs.entry(program).or_insert_with(|| Some(Program::default()));
        match (known.as_mut(), glyphs) {
            (Some(known), Some((cid, (was, is), gids))) => {
                known.was.extend(was.iter().map(|cid| gids.glyph(*cid)));
                known.is.extend(is.iter().map(|cid| gids.glyph(*cid)));
                known.fonts.insert(cid);
            }
            _ => *known = None,
        }
    }
    for (program, shown) in programs {
        let Some(shown) = shown.filter(|shown| shown.was != shown.is) else { continue };
        let Object::Stream(s) = &*doc.get(program) else { continue };
        let written = super::undamaged(doc, s).and_then(|data| without_glyphs(&data, &shown.was, &shown.is));
        let Some((data, was, is)) = written else { continue };
        let length: Dict = [(b"Length1".to_vec(), Object::Int(i64::try_from(data.len()).unwrap_or(i64::MAX)))].into_iter().collect();
        doc.set(program, Object::Stream(Stream::flate(length, &data)));
        parts(doc, &shown.fonts, (&was, &is), cid_fonts);
        sets(doc, &shown, cid_fonts)?;
    }
    Ok(())
}

/// Count the CIDs of the glyphs `was`, which the text of `fonts` was drawn with, as shown, and those of `is`
/// as still shown. One that text itself showed stays as it is: it can be gone while its glyph is still a part.
fn parts(doc: &Document, fonts: &HashSet<ObjRef>, (was, is): (&HashSet<u32>, &HashSet<u32>), cid_fonts: &mut HashMap<ObjRef, Option<Shown>>) {
    for font in fonts {
        let Some((Some((shown, still)), gids)) = cid_fonts.get_mut(font).zip(Gids::of(doc, *font)) else { continue };
        for cid in gids.cids(was) {
            if shown.insert(cid) && is.contains(&gids.glyph(cid)) {
                still.insert(cid);
            }
        }
    }
}

/// Take the CIDs whose glyph left `program` out of the `/CIDSet`s over it.
fn sets(doc: &mut Document, program: &Program, cid_fonts: &HashMap<ObjRef, Option<Shown>>) -> Result<(), CosError> {
    // By the descriptor, which CIDFonts can share.
    let mut sets: HashMap<ObjRef, HashSet<u32>> = HashMap::new();
    for font in &program.fonts {
        let Some((Some((was, is)), gids)) = cid_fonts.get(font).zip(Gids::of(doc, *font)) else { continue };
        let Some(descriptor) = doc.get(*font).as_dict().and_then(|d| d.reference(b"FontDescriptor")) else { continue };
        let gone = was.difference(is).filter(|cid| !program.is.contains(&gids.glyph(**cid)));
        sets.entry(super::object_of(doc, descriptor)).or_default().extend(gone);
    }
    for (descriptor, gone) in sets {
        let set = doc.get(descriptor).as_dict().and_then(|d| set_without(doc, d.get(b"CIDSet")?, &gone));
        if let Some(set) = set {
            let set = doc.add(Object::Stream(Stream::flate(Dict::new(), &set)));
            doc.update_dict(descriptor, |d| d.set(b"CIDSet".to_vec(), Object::Ref(set)))?;
        }
    }
    Ok(())
}

/// The bits of the `/CIDSet` `set` without the CIDs `gone`. `None` when it stays: it can't be read, or lists
/// every CID from 1 to its last. That says only how many glyphs the program has, as the program still does,
/// and PDF/A-2 asks for it: the empty glyphs count too.
fn set_without(doc: &Document, set: &Object, gone: &HashSet<u32>) -> Option<Vec<u8>> {
    let Object::Stream(set) = &*doc.resolve(set) else { return None };
    let mut bits = super::undamaged(doc, set)?;
    let has = |cid: usize| bits.get(cid / 8).is_some_and(|byte| byte & (0x80 >> (cid % 8)) != 0);
    let last = (1..bits.len().saturating_mul(8)).rev().find(|cid| has(*cid))?;
    if (1..last).all(has) {
        return None;
    }
    for cid in gone {
        if let Some(byte) = bits.get_mut(*cid as usize / 8) {
            *byte &= !(0x80 >> (cid % 8));
        }
    }
    bits.truncate(bits.iter().rposition(|byte| *byte != 0).map_or(0, |last| last + 1));
    Some(bits)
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

/// The glyphs of the CIDs of a CIDFont: its `/CIDToGIDMap`, `None` for Identity.
struct Gids(Option<Vec<u8>>);

impl Gids {
    /// `None` when the map of the CIDFont `font` can't be read.
    fn of(doc: &Document, font: ObjRef) -> Option<Self> {
        let map = doc.get(font).as_dict()?.get(b"CIDToGIDMap").map(|m| doc.resolve(m));
        match map.as_deref() {
            None => Some(Self(None)),
            Some(Object::Name(name)) if name == b"Identity" => Some(Self(None)),
            Some(Object::Stream(s)) => Some(Self(Some(super::undamaged(doc, s)?))),
            Some(_) => None,
        }
    }

    fn glyph(&self, cid: u32) -> u32 {
        match &self.0 {
            Some(map) => map.as_chunks::<2>().0.get(cid as usize).map_or(0, |pair| u32::from(u16::from_be_bytes(*pair))),
            None => cid,
        }
    }

    /// The CIDs of `glyphs`, but not of `.notdef`, which a map gives for every CID it doesn't use.
    fn cids(&self, glyphs: &HashSet<u32>) -> Vec<u32> {
        let listed = |cid: &u32| {
            let gid = self.glyph(*cid);
            gid != 0 && glyphs.contains(&gid)
        };
        match &self.0 {
            Some(map) => (0u32..).take(map.len() / 2).filter(listed).collect(),
            None => glyphs.iter().copied().filter(listed).collect(),
        }
    }
}
