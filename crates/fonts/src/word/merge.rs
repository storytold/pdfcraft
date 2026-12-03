//! One font split across several programs, merged into one font a Word document can embed.
//!
//! A producer may write one font as several programs under one subset tag and `/BaseFont`, each
//! drawing part of the text: Skia, for one, writes a simple TrueType font and a Type 0 font over
//! a CIDFontType2 program of the same face (ISO 32000-2 §9.6.4, §9.7.4). Neither alone has every
//! glyph the text needs. Merged, each character is drawn by the first program with an outline
//! for it: its glyph, and the glyphs its composite glyph is made of, are renumbered into one new
//! `glyf` and `loca`, with their advances and side bearings in `hmtx`, and the composite's
//! component glyph ids rewritten (OpenType, "glyf" table, composite glyph description).
//!
//! Programs are merged only when they are the same face, metrics and licence:
//!
//! - equal `head` unitsPerEm, macStyle and glyphDataFormat;
//! - equal `hhea` ascender, descender, lineGap and caret slope and offset, and equal `OS/2`
//!   sTypoAscender, sTypoDescender and sTypoLineGap: they set the line height and are design
//!   values, not extremes;
//! - equal `OS/2` fsType: one licence ([`super::permitted`] reads it, the least restrictive of
//!   several usage bits counting only as the OpenType spec says) that allows subsetting, since a
//!   merge keeps only the glyphs its text reaches; and equal usWeightClass,
//!   usWidthClass and fsSelection;
//! - byte-equal hinting programs (`cvt `, `fpgm`, `prep`, `gasp`, each in all or none): a glyph's
//!   instructions call the functions of its own program's `fpgm` and read its `cvt `.
//!
//! The values the spec defines as an extreme over the glyphs take the extreme over the programs:
//! `head` xMin and yMin the least, xMax and yMax the greatest; `hhea` advanceWidthMax and
//! xMaxExtent the greatest, minLeftSideBearing and minRightSideBearing the least; `OS/2`
//! usWinAscent and usWinDescent (the clipping extents) and usMaxContext the greatest; every
//! `maxp` maximum the greatest. `OS/2` ulUnicodeRange and ulCodePageRange are the union of the
//! programs' bits, and usFirstCharIndex and usLastCharIndex the merged `cmap`'s first and last.
//! Everything else is the first program's.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::{MAX_PROGRAM, NO_SUBSETTING, Refusal, Source, WordFace, consistent, face, named, u16_at};

/// Most programs merged into one font.
pub const MAX_PARTS: usize = 16;
/// Most glyphs a merged font holds (`maxp` numGlyphs is 16-bit).
pub const MAX_GLYPHS: usize = 65_535;
/// Most components one composite glyph is read for, and deepest nesting of composites followed.
const MAX_COMPONENTS: usize = 256;
const MAX_DEPTH: usize = 16;

/// Hinting tables, which must be the same in every program merged.
const HINTING: [&[u8; 4]; 4] = [b"cvt ", b"fpgm", b"gasp", b"prep"];

/// Composite glyph flags (OpenType, "glyf" table).
const ARG_1_AND_2_ARE_WORDS: u16 = 0x0001;
const WE_HAVE_A_SCALE: u16 = 0x0008;
const MORE_COMPONENTS: u16 = 0x0020;
const WE_HAVE_AN_X_AND_Y_SCALE: u16 = 0x0040;
const WE_HAVE_A_TWO_BY_TWO: u16 = 0x0080;

/// Why the programs of one font are not merged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mismatch {
    UnitsPerEm,
    VerticalMetrics,
    Style,
    Permissions,
    Hinting,
}

impl std::fmt::Display for Mismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Mismatch::UnitsPerEm => "their units per em differ",
            Mismatch::VerticalMetrics => "their vertical metrics differ",
            Mismatch::Style => "their weight, width or style differ",
            Mismatch::Permissions => "their embedding permissions (fsType) differ",
            Mismatch::Hinting => "their hinting programs differ",
        })
    }
}

fn i16_at(b: &[u8], at: usize) -> Option<i16> {
    u16_at(b, at).map(|v| v as i16)
}

fn put16(b: &mut [u8], at: usize, v: u16) -> Option<()> {
    b.get_mut(at..at.checked_add(2)?)?.copy_from_slice(&v.to_be_bytes());
    Some(())
}

fn table<'a>(source: &Source<'a>, tag: &[u8; 4]) -> Result<&'a [u8], Refusal> {
    source.tables.get(tag).copied().ok_or(Refusal::Inconsistent)
}

/// Whether the 16-bit fields at `fields` of table `tag` are the same in every source.
fn agree(sources: &[Source<'_>], tag: &[u8; 4], fields: &[usize]) -> Result<bool, Refusal> {
    let first = sources.first().ok_or(Refusal::Inconsistent)?;
    let first = table(first, tag)?;
    for s in sources {
        let t = table(s, tag)?;
        for &at in fields {
            if u16_at(t, at).ok_or(Refusal::Inconsistent)? != u16_at(first, at).ok_or(Refusal::Inconsistent)? {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// The merged value of the field at `at` of table `tag`: `pick` over every source's.
fn over<T: Copy>(sources: &[Source<'_>], tag: &[u8; 4], at: usize, read: fn(&[u8], usize) -> Option<T>, pick: fn(T, T) -> T) -> Result<T, Refusal> {
    let mut out: Option<T> = None;
    for s in sources {
        let v = read(table(s, tag)?, at).ok_or(Refusal::Inconsistent)?;
        out = Some(out.map_or(v, |o| pick(o, v)));
    }
    out.ok_or(Refusal::Inconsistent)
}

/// Glyph `gid`'s data in `source` (empty for a glyph without an outline).
fn glyph<'a>(source: &Source<'a>, gid: u16) -> Result<&'a [u8], Refusal> {
    let head = table(source, b"head")?;
    let loca = table(source, b"loca")?;
    let glyf = table(source, b"glyf")?;
    let long = u16_at(head, 50).ok_or(Refusal::Inconsistent)? == 1;
    let at = |g: usize| -> Option<usize> {
        if long {
            super::u32_at(loca, g.checked_mul(4)?).and_then(|v| usize::try_from(v).ok())
        } else {
            u16_at(loca, g.checked_mul(2)?).map(|v| usize::from(v) * 2)
        }
    };
    let g = usize::from(gid);
    let (start, end) = at(g).zip(g.checked_add(1).and_then(at)).ok_or(Refusal::Inconsistent)?;
    glyf.get(start..end).ok_or(Refusal::Inconsistent)
}

/// Glyph `gid`'s advance width and left side bearing in `source` (OpenType, "hmtx" table: a glyph
/// past numberOfHMetrics has the last advance).
fn metric(source: &Source<'_>, gid: u16) -> Result<(u16, u16), Refusal> {
    let hmtx = table(source, b"hmtx")?;
    let long = usize::from(u16_at(table(source, b"hhea")?, 34).ok_or(Refusal::Inconsistent)?);
    let g = usize::from(gid);
    let found = if g < long {
        u16_at(hmtx, g * 4).zip(u16_at(hmtx, g * 4 + 2))
    } else {
        let last = long.checked_sub(1).ok_or(Refusal::Inconsistent)?;
        u16_at(hmtx, last * 4).zip(u16_at(hmtx, long * 4 + (g - long) * 2))
    };
    found.ok_or(Refusal::Inconsistent)
}

/// The byte offsets of the component glyph ids of a composite glyph, with the ids; none for a
/// simple or empty glyph. `None` when the composite's records run past its data.
fn components(data: &[u8]) -> Option<Vec<(usize, u16)>> {
    if data.is_empty() || i16_at(data, 0)? >= 0 {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    let mut at = 10usize;
    loop {
        let flags = u16_at(data, at)?;
        let gid = u16_at(data, at.checked_add(2)?)?;
        out.push((at + 2, gid));
        let args = if flags & ARG_1_AND_2_ARE_WORDS != 0 { 4 } else { 2 };
        let scale = if flags & WE_HAVE_A_SCALE != 0 {
            2
        } else if flags & WE_HAVE_AN_X_AND_Y_SCALE != 0 {
            4
        } else if flags & WE_HAVE_A_TWO_BY_TWO != 0 {
            8
        } else {
            0
        };
        at = at.checked_add(4 + args + scale)?;
        if at > data.len() || out.len() > MAX_COMPONENTS {
            return None;
        }
        if flags & MORE_COMPONENTS == 0 {
            return Some(out);
        }
    }
}

/// The glyphs taken into the merged font, in their new order, each `(source, old id)`.
#[derive(Default)]
struct Glyphs {
    order: Vec<(usize, u16)>,
    ids: HashMap<(usize, u16), u16>,
}

impl Glyphs {
    /// The new id of glyph `gid` of source `s`, taking it and the glyphs it is made of.
    fn take(&mut self, sources: &[Source<'_>], s: usize, gid: u16, path: &mut HashSet<u16>) -> Result<u16, Refusal> {
        // A glyph made of itself, through any depth of composites, is no outline.
        if path.contains(&gid) {
            return Err(Refusal::Inconsistent);
        }
        if let Some(&id) = self.ids.get(&(s, gid)) {
            return Ok(id);
        }
        let source = sources.get(s).ok_or(Refusal::Inconsistent)?;
        if gid >= source.glyphs || path.len() >= MAX_DEPTH {
            return Err(Refusal::Inconsistent);
        }
        path.insert(gid);
        if self.order.len() >= MAX_GLYPHS {
            return Err(Refusal::TooLarge);
        }
        let id = u16::try_from(self.order.len()).map_err(|_| Refusal::TooLarge)?;
        self.order.push((s, gid));
        self.ids.insert((s, gid), id);
        for (_, component) in components(glyph(source, gid)?).ok_or(Refusal::Inconsistent)? {
            self.take(sources, s, component, path)?;
        }
        path.remove(&gid);
        Ok(id)
    }
}

/// The programs of one font (`programs`, in the order to prefer them), merged into one standalone
/// font named `family` that a Word document can embed, when each may be embedded as
/// [`super::word_face`] takes one and they are one face (see the module's documentation).
/// `subset`: the PDF says the programs are subsets.
pub fn merged_word_face(programs: &[&[u8]], family: &str, subset: bool) -> Result<WordFace, Refusal> {
    // Each program is at most MAX_PROGRAM (`Source::read`), and so is what is written of them.
    if programs.len() > MAX_PARTS {
        return Err(Refusal::TooLarge);
    }
    let family = named(family)?;
    let sources = programs.iter().map(|p| Source::read(p, subset)).collect::<Result<Vec<_>, _>>()?;
    let Some(first) = sources.first() else { return Err(Refusal::Unreadable) };
    if !agree(&sources, b"head", &[18])? {
        return Err(Refusal::Unmergeable(Mismatch::UnitsPerEm));
    }
    if !agree(&sources, b"hhea", &[4, 6, 8, 18, 20, 22])? || !agree(&sources, b"OS/2", &[68, 70, 72])? {
        return Err(Refusal::Unmergeable(Mismatch::VerticalMetrics));
    }
    if sources.iter().any(|s| s.fs_type != first.fs_type) {
        return Err(Refusal::Unmergeable(Mismatch::Permissions));
    }
    // A merge takes only the glyphs the text reaches: it subsets even whole programs, which a
    // licence that forbids subsetting does not allow (OpenType, "OS/2" table, fsType bit 8).
    if first.fs_type & NO_SUBSETTING != 0 {
        return Err(Refusal::NoSubsetting);
    }
    if !agree(&sources, b"head", &[44, 52])? || !agree(&sources, b"OS/2", &[4, 6, 62])? {
        return Err(Refusal::Unmergeable(Mismatch::Style));
    }
    if HINTING.iter().any(|tag| sources.iter().any(|s| s.tables.get(*tag) != first.tables.get(*tag))) {
        return Err(Refusal::Unmergeable(Mismatch::Hinting));
    }

    // Each character from the first program that maps it (to an outline, but for a space).
    let mut chosen: BTreeMap<u32, (usize, u16)> = BTreeMap::new();
    for (s, source) in sources.iter().enumerate() {
        for (&cp, &gid) in &source.mappings {
            chosen.entry(cp).or_insert((s, gid));
        }
    }
    let mut glyphs = Glyphs::default();
    glyphs.take(&sources, 0, 0, &mut HashSet::new())?;
    let mut mappings: BTreeMap<u32, u16> = BTreeMap::new();
    for (&cp, &(s, gid)) in &chosen {
        mappings.insert(cp, glyphs.take(&sources, s, gid, &mut HashSet::new())?);
    }

    // `glyf`, `loca` (long offsets) and `hmtx` (every glyph a long metric) of the new order.
    let mut glyf: Vec<u8> = Vec::new();
    let mut loca: Vec<u8> = Vec::new();
    let mut hmtx: Vec<u8> = Vec::new();
    for &(s, gid) in &glyphs.order {
        let source = sources.get(s).ok_or(Refusal::Inconsistent)?;
        loca.extend_from_slice(&u32::try_from(glyf.len()).map_err(|_| Refusal::TooLarge)?.to_be_bytes());
        let data = glyph(source, gid)?;
        let start = glyf.len();
        glyf.extend_from_slice(data);
        for (at, component) in components(data).ok_or(Refusal::Inconsistent)? {
            let id = *glyphs.ids.get(&(s, component)).ok_or(Refusal::Inconsistent)?;
            put16(&mut glyf, start.checked_add(at).ok_or(Refusal::TooLarge)?, id).ok_or(Refusal::Inconsistent)?;
        }
        glyf.resize(glyf.len().div_ceil(4) * 4, 0);
        if glyf.len() > MAX_PROGRAM {
            return Err(Refusal::TooLarge);
        }
        let (advance, lsb) = metric(source, gid)?;
        hmtx.extend_from_slice(&advance.to_be_bytes());
        hmtx.extend_from_slice(&lsb.to_be_bytes());
    }
    loca.extend_from_slice(&u32::try_from(glyf.len()).map_err(|_| Refusal::TooLarge)?.to_be_bytes());
    let count = u16::try_from(glyphs.order.len()).map_err(|_| Refusal::TooLarge)?;

    let mut head = table(first, b"head")?.to_vec();
    let mut hhea = table(first, b"hhea")?.to_vec();
    let mut maxp = table(first, b"maxp")?.to_vec();
    let mut os2 = table(first, b"OS/2")?.to_vec();
    let fill = || Refusal::Inconsistent;
    // head: the bounding box over every program's, and long glyph offsets.
    put16(&mut head, 36, over(&sources, b"head", 36, i16_at, i16::min)? as u16).ok_or_else(fill)?;
    put16(&mut head, 38, over(&sources, b"head", 38, i16_at, i16::min)? as u16).ok_or_else(fill)?;
    put16(&mut head, 40, over(&sources, b"head", 40, i16_at, i16::max)? as u16).ok_or_else(fill)?;
    put16(&mut head, 42, over(&sources, b"head", 42, i16_at, i16::max)? as u16).ok_or_else(fill)?;
    put16(&mut head, 50, 1).ok_or_else(fill)?;
    // hhea: the extremes over every program's, and a long metric per glyph.
    put16(&mut hhea, 10, over(&sources, b"hhea", 10, u16_at, u16::max)?).ok_or_else(fill)?;
    put16(&mut hhea, 12, over(&sources, b"hhea", 12, i16_at, i16::min)? as u16).ok_or_else(fill)?;
    put16(&mut hhea, 14, over(&sources, b"hhea", 14, i16_at, i16::min)? as u16).ok_or_else(fill)?;
    put16(&mut hhea, 16, over(&sources, b"hhea", 16, i16_at, i16::max)? as u16).ok_or_else(fill)?;
    put16(&mut hhea, 34, count).ok_or_else(fill)?;
    // maxp: the glyph count, and each version 1.0 maximum the greatest of the programs'.
    put16(&mut maxp, 4, count).ok_or_else(fill)?;
    if sources.iter().all(|s| s.tables.get(b"maxp").is_some_and(|m| m.len() >= 32)) {
        for at in (6..32).step_by(2) {
            put16(&mut maxp, at, over(&sources, b"maxp", at, u16_at, u16::max)?).ok_or_else(fill)?;
        }
    }
    // OS/2: the clipping extents the greatest, the ranges' bits the union, the character range
    // the merged cmap's.
    put16(&mut os2, 74, over(&sources, b"OS/2", 74, u16_at, u16::max)?).ok_or_else(fill)?;
    put16(&mut os2, 76, over(&sources, b"OS/2", 76, u16_at, u16::max)?).ok_or_else(fill)?;
    let bits = |os2: &mut Vec<u8>, from: usize, to: usize| -> Result<(), Refusal> {
        if sources.iter().all(|s| s.tables.get(b"OS/2").is_some_and(|t| t.len() >= to)) {
            for at in (from..to).step_by(2) {
                put16(os2, at, over(&sources, b"OS/2", at, u16_at, |a, b| a | b)?).ok_or_else(fill)?;
            }
        }
        Ok(())
    };
    bits(&mut os2, 42, 58)?;
    bits(&mut os2, 78, 86)?;
    if sources.iter().all(|s| s.tables.get(b"OS/2").is_some_and(|t| t.len() >= 96)) {
        put16(&mut os2, 94, over(&sources, b"OS/2", 94, u16_at, u16::max)?).ok_or_else(fill)?;
    }
    let low = mappings.keys().next().map_or(0, |&c| u16::try_from(c).unwrap_or(0xFFFF));
    let high = mappings.keys().next_back().map_or(0, |&c| u16::try_from(c).unwrap_or(0xFFFF));
    put16(&mut os2, 64, low).ok_or_else(fill)?;
    put16(&mut os2, 66, high).ok_or_else(fill)?;

    let mut tables: BTreeMap<[u8; 4], Vec<u8>> = BTreeMap::new();
    for tag in HINTING {
        if let Some(t) = first.tables.get(tag) {
            tables.insert(*tag, t.to_vec());
        }
    }
    let size = [&glyf, &loca, &hmtx].iter().try_fold(0usize, |sum, t| sum.checked_add(t.len())).ok_or(Refusal::TooLarge)?;
    if size > MAX_PROGRAM {
        return Err(Refusal::TooLarge);
    }
    tables.insert(*b"glyf", glyf);
    tables.insert(*b"loca", loca);
    tables.insert(*b"hmtx", hmtx);
    tables.insert(*b"head", head);
    tables.insert(*b"hhea", hhea);
    tables.insert(*b"maxp", maxp);
    tables.insert(*b"OS/2", os2);
    let borrowed: BTreeMap<[u8; 4], &[u8]> = tables.iter().map(|(t, d)| (*t, d.as_slice())).collect();
    consistent(&borrowed, usize::from(count)).ok_or(Refusal::Inconsistent)?;
    let post = sources.iter().find_map(|s| s.post);
    face(tables, post, first.selection, &mappings, family)
}

#[cfg(test)]
mod tests;
