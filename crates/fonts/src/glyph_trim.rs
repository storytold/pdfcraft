//! A TrueType program reduced to the glyphs a document draws. Glyph ids stay as they are, so the
//! PDF font dictionaries and the page content that number them need no change.

use std::collections::BTreeSet;

use skrifa::{FontRef, MetadataProvider, raw::TableProvider, raw::types::Tag};

/// Tables that rendering a glyph by its id, or reading the face's names and licence, needs.
/// Layout tables are left out: text is stored as positioned glyphs.
const COPIED: [&[u8; 4]; 9] = [b"OS/2", b"cvt ", b"fpgm", b"gasp", b"hhea", b"hmtx", b"maxp", b"name", b"prep"];

/// OS/2 `fsType`: the font may only be embedded whole.
const NO_SUBSETTING: u16 = 0x0100;

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    data.get(at..at.checked_add(2)?)?.try_into().ok().map(u16::from_be_bytes)
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at.checked_add(4)?)?.try_into().ok().map(u32::from_be_bytes)
}

/// The outline of each glyph in `glyf`.
struct Outlines<'a> {
    glyf: &'a [u8],
    loca: &'a [u8],
    long: bool,
}

impl<'a> Outlines<'a> {
    fn offset(&self, index: usize) -> Option<usize> {
        if self.long {
            u32_at(self.loca, index.checked_mul(4)?).and_then(|o| usize::try_from(o).ok())
        } else {
            u16_at(self.loca, index.checked_mul(2)?).map(|o| usize::from(o) * 2)
        }
    }

    fn get(&self, glyph: u16) -> Option<&'a [u8]> {
        let index = usize::from(glyph);
        self.glyf.get(self.offset(index)?..self.offset(index.checked_add(1)?)?)
    }

    /// The glyphs a composite outline is made of; empty for a simple one. `None` when it is cut short.
    fn components(&self, glyph: u16) -> Option<Vec<u16>> {
        const WORDS: u16 = 0x0001;
        const SCALE: u16 = 0x0008;
        const MORE: u16 = 0x0020;
        const XY_SCALE: u16 = 0x0040;
        const TWO_BY_TWO: u16 = 0x0080;
        let data = self.get(glyph)?;
        if data.is_empty() || u16_at(data, 0)? < 0x8000 {
            return Some(Vec::new());
        }
        let mut found = Vec::new();
        let mut at = 10usize;
        loop {
            let flags = u16_at(data, at)?;
            found.push(u16_at(data, at.checked_add(2)?)?);
            let arguments = if flags & WORDS != 0 { 4 } else { 2 };
            let transform = match flags {
                f if f & SCALE != 0 => 2,
                f if f & XY_SCALE != 0 => 4,
                f if f & TWO_BY_TWO != 0 => 8,
                _ => 0,
            };
            at = at.checked_add(4 + arguments + transform)?;
            if flags & MORE == 0 {
                return Some(found);
            }
        }
    }
}

/// `bytes`, a TrueType program, with the outlines of `glyphs` (and of the glyphs those are composed
/// of) and glyph 0 only. The other glyph ids stay, empty.
pub fn keep_glyphs(bytes: &[u8], glyphs: &BTreeSet<u16>) -> Result<Vec<u8>, String> {
    const DAMAGED: &str = "the font program's outlines can't be read";
    let font = FontRef::new(bytes).map_err(|e| e.to_string())?;
    if font.os2().is_ok_and(|t| t.fs_type() & NO_SUBSETTING != 0) {
        return Err("this font's embedding permissions prohibit subsetting".into());
    }
    let table = |tag: &[u8; 4]| font.table_data(Tag::new(tag)).map(|d| d.as_bytes());
    let count = font.maxp().map_err(|e| e.to_string())?.num_glyphs();
    let mut head = table(b"head").ok_or(DAMAGED)?.to_vec();
    let outlines =
        Outlines { glyf: table(b"glyf").ok_or(DAMAGED)?, loca: table(b"loca").ok_or(DAMAGED)?, long: u16_at(&head, 50).ok_or(DAMAGED)? != 0 };

    let mut kept = BTreeSet::new();
    let mut pending: Vec<u16> = glyphs.iter().copied().chain([0]).collect();
    while let Some(glyph) = pending.pop() {
        if glyph >= count {
            return Err(DAMAGED.into());
        }
        if kept.insert(glyph) {
            pending.extend(outlines.components(glyph).ok_or(DAMAGED)?);
        }
    }

    let mut glyf = Vec::new();
    let mut loca = Vec::with_capacity((usize::from(count) + 1) * 4);
    for glyph in 0..count {
        loca.extend_from_slice(&u32::try_from(glyf.len()).map_err(|_| DAMAGED)?.to_be_bytes());
        if kept.contains(&glyph) {
            glyf.extend_from_slice(outlines.get(glyph).ok_or(DAMAGED)?);
            glyf.resize(glyf.len().next_multiple_of(4), 0);
        }
    }
    loca.extend_from_slice(&u32::try_from(glyf.len()).map_err(|_| DAMAGED)?.to_be_bytes());
    // `loca` is written with long offsets; the checksum is set once the file is laid out.
    head.get_mut(50..52).ok_or(DAMAGED)?.copy_from_slice(&1u16.to_be_bytes());
    head.get_mut(8..12).ok_or(DAMAGED)?.fill(0);

    let mut tables: Vec<([u8; 4], Vec<u8>)> = COPIED.iter().filter_map(|tag| Some((**tag, table(tag)?.to_vec()))).collect();
    if let Some(post) = table(b"post").and_then(|p| p.get(..32)) {
        // Version 3: no glyph names.
        let mut post = post.to_vec();
        if let Some(version) = post.get_mut(..4) {
            version.copy_from_slice(&0x0003_0000u32.to_be_bytes());
        }
        tables.push((*b"post", post));
    }
    tables.extend([(*b"cmap", character_map(&font, &kept)?), (*b"glyf", glyf), (*b"head", head), (*b"loca", loca)]);
    tables.sort_by_key(|(tag, _)| *tag);
    assemble(&tables)
}

/// A format 12 character map of the characters whose glyphs are kept.
fn character_map(font: &FontRef, kept: &BTreeSet<u16>) -> Result<Vec<u8>, String> {
    let mut mapped: Vec<(u32, u32)> = font
        .charmap()
        .mappings()
        .map(|(c, g)| (c, g.to_u32()))
        .filter(|(_, g)| *g != 0 && u16::try_from(*g).is_ok_and(|g| kept.contains(&g)))
        .collect();
    mapped.sort_unstable();
    mapped.dedup_by_key(|(c, _)| *c);
    let groups = u32::try_from(mapped.len()).map_err(|_| "too many characters")?;
    let mut out = Vec::with_capacity(28 + mapped.len() * 12);
    // Version 0, one subtable: platform 3 (Windows), encoding 10 (full Unicode), at offset 12.
    for v in [0u16, 1, 3, 10] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    out.extend_from_slice(&12u32.to_be_bytes());
    out.extend_from_slice(&12u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    for v in [groups.saturating_mul(12).saturating_add(16), 0, groups] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    for (c, g) in mapped {
        for v in [c, c, g] {
            out.extend_from_slice(&v.to_be_bytes());
        }
    }
    Ok(out)
}

fn checksum(data: &[u8]) -> u32 {
    data.chunks(4).fold(0u32, |sum, chunk| {
        let word = chunk.iter().chain(&[0; 4]).take(4).fold(0u32, |w, b| (w << 8) | u32::from(*b));
        sum.wrapping_add(word)
    })
}

/// An sfnt file of `tables`, which are sorted by tag.
fn assemble(tables: &[([u8; 4], Vec<u8>)]) -> Result<Vec<u8>, String> {
    let too_large = |_| "the font program is too large".to_string();
    let count = u16::try_from(tables.len()).map_err(too_large)?;
    let power = count.checked_ilog2().unwrap_or(0) as u16;
    let range = 16u16 << power;
    let mut out = 0x0001_0000u32.to_be_bytes().to_vec();
    for v in [count, range, power, (count * 16).saturating_sub(range)] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    let mut at = 12 + tables.len() * 16;
    let mut head = None;
    for (tag, data) in tables {
        if tag == b"head" {
            head = Some(at);
        }
        out.extend_from_slice(tag);
        for v in [checksum(data), u32::try_from(at).map_err(too_large)?, u32::try_from(data.len()).map_err(too_large)?] {
            out.extend_from_slice(&v.to_be_bytes());
        }
        at += data.len().next_multiple_of(4);
    }
    for (_, data) in tables {
        out.extend_from_slice(data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    let adjustment = 0xB1B0_AFBAu32.wrapping_sub(checksum(&out));
    if let Some(field) = head.and_then(|h| out.get_mut(h + 8..h + 12)) {
        field.copy_from_slice(&adjustment.to_be_bytes());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use skrifa::{
        GlyphId,
        instance::{LocationRef, Size},
        outline::{DrawSettings, OutlinePen},
    };

    #[derive(Default, PartialEq, Debug)]
    struct Path(Vec<(u8, [f32; 6])>);

    impl OutlinePen for Path {
        fn move_to(&mut self, x: f32, y: f32) {
            self.0.push((0, [x, y, 0.0, 0.0, 0.0, 0.0]));
        }
        fn line_to(&mut self, x: f32, y: f32) {
            self.0.push((1, [x, y, 0.0, 0.0, 0.0, 0.0]));
        }
        fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
            self.0.push((2, [a, b, x, y, 0.0, 0.0]));
        }
        fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
            self.0.push((3, [a, b, c, d, x, y]));
        }
        fn close(&mut self) {
            self.0.push((4, [0.0; 6]));
        }
    }

    fn path(font: &FontRef, glyph: GlyphId) -> Path {
        let mut path = Path::default();
        font.outline_glyphs().get(glyph).unwrap().draw(DrawSettings::unhinted(Size::unscaled(), LocationRef::default()), &mut path).unwrap();
        path
    }

    #[test]
    fn kept_glyphs_draw_the_same_and_the_rest_are_gone() {
        let bytes = include_bytes!("../../../assets/fonts/Inter-Regular.ttf");
        let full = FontRef::new(bytes).unwrap();
        // "é" is composite in many faces: its parts must come along.
        let text = "Aé7";
        let ids: Vec<GlyphId> = text.chars().map(|c| full.charmap().map(c).unwrap()).collect();
        let small = keep_glyphs(bytes, &ids.iter().map(|g| g.to_u32() as u16).collect()).unwrap();
        assert!(small.len() < bytes.len() / 4);
        let trimmed = FontRef::new(&small).unwrap();
        for (c, id) in text.chars().zip(ids) {
            assert_eq!(trimmed.charmap().map(c), Some(id));
            let drawn = path(&trimmed, id);
            assert!(!drawn.0.is_empty());
            assert_eq!(drawn, path(&full, id));
            let advance = |f: &FontRef| f.glyph_metrics(Size::unscaled(), LocationRef::default()).advance_width(id);
            assert_eq!(advance(&trimmed), advance(&full));
        }
        assert_eq!(trimmed.charmap().map('Q'), None);
        assert!(path(&trimmed, full.charmap().map('Q').unwrap()).0.is_empty());
    }

    #[test]
    fn a_font_that_prohibits_subsetting_is_refused() {
        let mut bytes = include_bytes!("../../../assets/fonts/Inter-Regular.ttf").to_vec();
        let glyphs = BTreeSet::from([40]);
        assert!(keep_glyphs(&bytes, &glyphs).is_ok());
        let os2 = FontRef::new(&bytes).unwrap().table_data(Tag::new(b"OS/2")).unwrap().as_bytes().as_ptr() as usize - bytes.as_ptr() as usize;
        bytes[os2 + 8..os2 + 10].copy_from_slice(&NO_SUBSETTING.to_be_bytes());
        assert!(keep_glyphs(&bytes, &glyphs).is_err());
    }

    #[test]
    fn damaged_programs_are_refused() {
        let bytes = include_bytes!("../../../assets/fonts/Inter-Regular.ttf");
        assert!(keep_glyphs(b"not a font", &BTreeSet::from([1])).is_err());
        assert!(keep_glyphs(bytes, &BTreeSet::from([u16::MAX])).is_err());
        assert!(keep_glyphs(&bytes[..bytes.len() / 3], &BTreeSet::from([40])).is_err());
    }
}
