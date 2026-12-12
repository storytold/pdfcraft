//! Slimming a TrueType font program embedded in a PDF (`/FontFile2`, ISO 32000-2 §9.9): the tables a
//! PDF reader never uses to draw it are taken out, and, when asked, its character map and glyph
//! names lose the entries of glyphs the subset left empty.
//!
//! A PDF selects glyphs itself, through its encoding or `/CIDToGIDMap`, and positions them with its
//! own widths, so no reader shapes text with an embedded font: its layout tables (`GSUB`, `GPOS`,
//! `GDEF`, `BASE`, `JSTF`, `kern`) and its signature (`DSIG`, which no longer matches a subset) are
//! never read. Every other table is kept as it is, unknown ones included.
//!
//! A subset written by a layout program keeps every glyph of the font, with the unused ones empty,
//! and its `cmap` and `post` still list them all: often most of the file. With `trim_maps`, a
//! Unicode `cmap` subtable keeps the characters whose glyphs have outlines, and blank characters
//! (spaces, controls, format characters), whose glyphs are empty on purpose; a version 2 `post`
//! keeps the names of the glyphs that have outlines or that the `cmap` still maps, and the names
//! of the Macintosh standard set, which cost nothing. A reader looking up a character the subset
//! emptied finds `.notdef` instead of an empty glyph: nothing a page of the document draws, as the
//! subset kept what it draws.
//!
//! Anything this doesn't read with certainty (a collection, CFF outlines, a malformed directory, a
//! `cmap` subtable format other than 0, 4, 6 and 12) leaves the font, or that table, as it is.

use std::collections::{BTreeMap, BTreeSet};

/// Tables a PDF reader never reads from an embedded TrueType font.
const UNREAD: [&[u8; 4]; 7] = [b"GSUB", b"GPOS", b"GDEF", b"BASE", b"JSTF", b"kern", b"DSIG"];

/// More tables than any font has: the directory of a hostile file is read no further.
const MAX_TABLES: usize = 256;

/// The font program `data` slimmed, or `None` when there is nothing to take out or it can't be read
/// with certainty. With `trim_maps`, `cmap` and `post` are trimmed too (see the module notes).
pub(crate) fn slim(data: &[u8], trim_maps: bool) -> Option<Vec<u8>> {
    let tables = read_tables(data)?;
    let mut out: BTreeMap<[u8; 4], Vec<u8>> = BTreeMap::new();
    let mut changed = false;
    for (tag, body) in &tables {
        if UNREAD.contains(&tag) {
            changed = true;
        } else {
            out.insert(*tag, body.to_vec());
        }
    }
    if trim_maps && let Some(empty) = empty_glyphs(&tables) {
        // Without a `cmap` this reads, every glyph keeps its name: the `cmap` may map any of them.
        let mut mapped: BTreeSet<u16> = (0..u16::try_from(empty.len()).ok()?).collect();
        if let Some(cmap) = tables.get(b"cmap")
            && let Some((new, kept)) = trim_cmap(cmap, &empty)
        {
            mapped = kept;
            if new.as_slice() != *cmap {
                out.insert(*b"cmap", new);
                changed = true;
            }
        }
        if let Some(post) = tables.get(b"post")
            && let Some(new) = trim_post(post, &empty, &mapped)
            && new.as_slice() != *post
        {
            out.insert(*b"post", new);
            changed = true;
        }
    }
    if !changed {
        return None;
    }
    let font = write_font(sfnt_version(data)?, &out)?;
    (font.len() < data.len()).then_some(font)
}

fn u16_at(d: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(d.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

/// TrueType outlines: `0x00010000` or `true`. A collection (`ttcf`) or CFF outlines (`OTTO`) aren't
/// read.
fn sfnt_version(data: &[u8]) -> Option<u32> {
    let v = u32_at(data, 0)?;
    (v == 0x0001_0000 || v == u32::from_be_bytes(*b"true")).then_some(v)
}

/// The tables of `data` by tag, each within the file; `None` for anything malformed, a tag twice
/// among them.
fn read_tables(data: &[u8]) -> Option<BTreeMap<[u8; 4], &[u8]>> {
    sfnt_version(data)?;
    let n = usize::from(u16_at(data, 4)?);
    if n == 0 || n > MAX_TABLES {
        return None;
    }
    let mut tables = BTreeMap::new();
    for i in 0..n {
        let rec = 12usize.checked_add(i.checked_mul(16)?)?;
        let tag: [u8; 4] = data.get(rec..rec.checked_add(4)?)?.try_into().ok()?;
        let off = usize::try_from(u32_at(data, rec.checked_add(8)?)?).ok()?;
        let len = usize::try_from(u32_at(data, rec.checked_add(12)?)?).ok()?;
        let body = data.get(off..off.checked_add(len)?)?;
        if tables.insert(tag, body).is_some() {
            return None;
        }
    }
    Some(tables)
}

/// For each glyph, whether its outline is empty, from `head`, `maxp` and `loca`.
fn empty_glyphs(tables: &BTreeMap<[u8; 4], &[u8]>) -> Option<Vec<bool>> {
    let head = tables.get(b"head")?;
    let long = match u16_at(head, 50)? {
        0 => false,
        1 => true,
        _ => return None,
    };
    let n = usize::from(u16_at(tables.get(b"maxp")?, 4)?);
    let loca = tables.get(b"loca")?;
    let glyf_len = tables.get(b"glyf")?.len();
    let at = |i: usize| -> Option<usize> {
        if long { usize::try_from(u32_at(loca, i.checked_mul(4)?)?).ok() } else { Some(usize::from(u16_at(loca, i.checked_mul(2)?)?) * 2) }
    };
    let mut empty = Vec::with_capacity(n);
    let mut start = at(0)?;
    for i in 0..n {
        let end = at(i.checked_add(1)?)?;
        if end < start || end > glyf_len {
            return None;
        }
        empty.push(end == start);
        start = end;
    }
    Some(empty)
}

/// A character whose glyph is empty on purpose: a space, a control or a format character.
fn blank(c: u32) -> bool {
    matches!(c,
        0..=0x20 | 0x7F..=0xA0 | 0xAD | 0x034F | 0x061C | 0x115F | 0x1160 | 0x1680 | 0x17B4 | 0x17B5
        | 0x180B..=0x180E | 0x2000..=0x200F | 0x2028..=0x202F | 0x205F..=0x206F | 0x2800 | 0x3000
        | 0x3164 | 0xFE00..=0xFE0F | 0xFEFF | 0xFFA0 | 0xFFF0..=0xFFFF | 0xE0000..=0xE0FFF)
}

/// One `cmap` subtable's mappings, character to glyph, for formats 0, 4, 6 and 12.
fn read_subtable(t: &[u8]) -> Option<BTreeMap<u32, u16>> {
    let mut map = BTreeMap::new();
    match u16_at(t, 0)? {
        0 => {
            for c in 0..256u32 {
                let g = *t.get(6 + c as usize)?;
                if g != 0 {
                    map.insert(c, u16::from(g));
                }
            }
        }
        4 => {
            let segs = usize::from(u16_at(t, 6)? / 2);
            let ends = 14usize;
            let starts = ends.checked_add(segs * 2 + 2)?;
            let deltas = starts.checked_add(segs * 2)?;
            let ranges = deltas.checked_add(segs * 2)?;
            for s in 0..segs {
                let end = u16_at(t, ends + s * 2)?;
                let start = u16_at(t, starts + s * 2)?;
                let delta = u16_at(t, deltas + s * 2)?;
                let range_at = ranges + s * 2;
                let range = usize::from(u16_at(t, range_at)?);
                if start > end {
                    return None;
                }
                for c in start..=end {
                    if c == 0xFFFF {
                        break;
                    }
                    let g = if range == 0 {
                        c.wrapping_add(delta)
                    } else {
                        let at = range_at.checked_add(range)?.checked_add(usize::from(c - start) * 2)?;
                        match u16_at(t, at)? {
                            0 => 0,
                            g => g.wrapping_add(delta),
                        }
                    };
                    if g != 0 {
                        map.insert(u32::from(c), g);
                    }
                }
            }
        }
        6 => {
            let first = u16_at(t, 6)?;
            let count = u16_at(t, 8)?;
            for i in 0..count {
                let g = u16_at(t, 10 + usize::from(i) * 2)?;
                if g != 0 {
                    map.insert(u32::from(first.checked_add(i)?), g);
                }
            }
        }
        12 => {
            let groups = usize::try_from(u32_at(t, 12)?).ok()?;
            // No more groups than the subtable holds.
            if groups > t.len() / 12 {
                return None;
            }
            for i in 0..groups {
                let at = 16 + i * 12;
                let (start, end, first) = (u32_at(t, at)?, u32_at(t, at + 4)?, u32_at(t, at + 8)?);
                if start > end || end > 0x10_FFFF {
                    return None;
                }
                for c in start..=end {
                    let g = u16::try_from(first.checked_add(c - start)?).ok()?;
                    if g != 0 {
                        map.insert(c, g);
                    }
                }
                if map.len() > 0x11_0000 {
                    return None;
                }
            }
        }
        _ => return None,
    }
    Some(map)
}

/// Runs of consecutive characters on consecutive glyphs: (first character, last, first glyph).
fn runs(map: &BTreeMap<u32, u16>) -> Vec<(u32, u32, u16)> {
    let mut out: Vec<(u32, u32, u16)> = Vec::new();
    for (&c, &g) in map {
        if let Some(last) = out.last_mut()
            && last.1.checked_add(1) == Some(c)
            && u32::from(last.2) + (c - last.0) == u32::from(g)
        {
            last.1 = c;
        } else {
            out.push((c, c, g));
        }
    }
    out
}

/// A format 4 subtable for `map` (characters below U+FFFF), each run a segment with its delta.
fn format4(map: &BTreeMap<u32, u16>) -> Option<Vec<u8>> {
    let mut segs: Vec<(u16, u16, u16)> = Vec::new();
    for (start, end, g) in runs(map) {
        let (start, end) = (u16::try_from(start).ok()?, u16::try_from(end).ok()?);
        if end == 0xFFFF {
            return None;
        }
        segs.push((start, end, g.wrapping_sub(start)));
    }
    segs.push((0xFFFF, 0xFFFF, 1));
    let n = u16::try_from(segs.len()).ok()?;
    let len = u16::try_from(16 + segs.len() * 8).ok()?;
    let mut entry = 0u16;
    while (2u32 << entry) <= u32::from(n) {
        entry += 1;
    }
    let search = 2u16.checked_shl(u32::from(entry))?;
    let mut t = Vec::with_capacity(usize::from(len));
    for v in [4, len, 0, n * 2, search, entry, (n * 2).wrapping_sub(search)] {
        t.extend_from_slice(&v.to_be_bytes());
    }
    segs.iter().for_each(|s| t.extend_from_slice(&s.1.to_be_bytes()));
    t.extend_from_slice(&[0, 0]);
    segs.iter().for_each(|s| t.extend_from_slice(&s.0.to_be_bytes()));
    segs.iter().for_each(|s| t.extend_from_slice(&s.2.to_be_bytes()));
    segs.iter().for_each(|_| t.extend_from_slice(&[0, 0]));
    Some(t)
}

/// A format 12 subtable for `map`.
fn format12(map: &BTreeMap<u32, u16>) -> Option<Vec<u8>> {
    let groups = runs(map);
    let len = u32::try_from(16 + groups.len() * 12).ok()?;
    let mut t = Vec::new();
    t.extend_from_slice(&12u16.to_be_bytes());
    t.extend_from_slice(&0u16.to_be_bytes());
    t.extend_from_slice(&len.to_be_bytes());
    t.extend_from_slice(&0u32.to_be_bytes());
    t.extend_from_slice(&u32::try_from(groups.len()).ok()?.to_be_bytes());
    for (start, end, g) in groups {
        for v in [start, end, u32::from(g)] {
            t.extend_from_slice(&v.to_be_bytes());
        }
    }
    Some(t)
}

/// `cmap` with its Unicode subtables trimmed (see the module notes), and the glyphs it still maps;
/// `None` when a subtable can't be read, so it stays as it is.
fn trim_cmap(cmap: &[u8], empty: &[bool]) -> Option<(Vec<u8>, BTreeSet<u16>)> {
    if u16_at(cmap, 0)? != 0 {
        return None;
    }
    let n = usize::from(u16_at(cmap, 2)?);
    let mut records = Vec::with_capacity(n);
    for i in 0..n {
        let at = 4 + i * 8;
        records.push((u16_at(cmap, at)?, u16_at(cmap, at + 2)?, usize::try_from(u32_at(cmap, at + 4)?).ok()?));
    }
    let mut kept = BTreeSet::new();
    // Each subtable once, by where it was: records may share one.
    let mut bodies: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
    for &(platform, encoding, off) in &records {
        if bodies.contains_key(&off) {
            continue;
        }
        let t = cmap.get(off..)?;
        let map = read_subtable(t)?;
        let unicode = platform == 0 || (platform == 3 && matches!(encoding, 1 | 10));
        let format = u16_at(t, 0)?;
        let body = if unicode && format != 0 {
            let map: BTreeMap<u32, u16> = map.into_iter().filter(|&(c, g)| empty.get(usize::from(g)).is_some_and(|e| !e || blank(c))).collect();
            kept.extend(map.values().copied());
            if map.keys().all(|&c| c < 0xFFFF) && format != 12 { format4(&map)? } else { format12(&map)? }
        } else {
            kept.extend(map.values().copied());
            // As it was, to its end as its format gives it.
            let len = match format {
                0 | 4 | 6 => usize::from(u16_at(t, 2)?),
                _ => usize::try_from(u32_at(t, 4)?).ok()?,
            };
            t.get(..len)?.to_vec()
        };
        bodies.insert(off, body);
    }
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&u16::try_from(n).ok()?.to_be_bytes());
    let mut at = 4 + n * 8;
    let mut placed: BTreeMap<usize, usize> = BTreeMap::new();
    for (off, body) in &bodies {
        placed.insert(*off, at);
        at = at.checked_add(body.len())?;
    }
    for &(platform, encoding, off) in &records {
        out.extend_from_slice(&platform.to_be_bytes());
        out.extend_from_slice(&encoding.to_be_bytes());
        out.extend_from_slice(&u32::try_from(*placed.get(&off)?).ok()?.to_be_bytes());
    }
    for body in bodies.values() {
        out.extend_from_slice(body);
    }
    Some((out, kept))
}

/// A version 2 `post` keeping the names of glyphs that have outlines, that `mapped` lists, or that
/// are standard Macintosh names; the others become `.notdef`, and names no glyph uses go.
fn trim_post(post: &[u8], empty: &[bool], mapped: &BTreeSet<u16>) -> Option<Vec<u8>> {
    if u32_at(post, 0)? != 0x0002_0000 {
        return None;
    }
    let n = usize::from(u16_at(post, 32)?);
    let mut index = Vec::with_capacity(n);
    for i in 0..n {
        index.push(u16_at(post, 34 + i * 2)?);
    }
    let mut names: Vec<&[u8]> = Vec::new();
    let mut at = 34 + n * 2;
    while at < post.len() {
        let len = usize::from(*post.get(at)?);
        names.push(post.get(at + 1..at + 1 + len)?);
        at += 1 + len;
    }
    let mut new_names: Vec<&[u8]> = Vec::new();
    let mut renumbered: BTreeMap<u16, u16> = BTreeMap::new();
    let mut out = post.get(..34)?.to_vec();
    for (g, &i) in index.iter().enumerate() {
        let keep = i < 258 || !empty.get(g).copied().unwrap_or(false) || mapped.contains(&u16::try_from(g).ok()?);
        let i = if !keep {
            0
        } else if i < 258 {
            i
        } else {
            let name = *names.get(usize::from(i - 258))?;
            match renumbered.get(&i) {
                Some(&j) => j,
                None => {
                    let j = 258 + u16::try_from(new_names.len()).ok()?;
                    new_names.push(name);
                    renumbered.insert(i, j);
                    j
                }
            }
        };
        out.extend_from_slice(&i.to_be_bytes());
    }
    for name in new_names {
        out.push(u8::try_from(name.len()).ok()?);
        out.extend_from_slice(name);
    }
    Some(out)
}

fn checksum(d: &[u8]) -> u32 {
    d.chunks(4).fold(0u32, |sum, c| {
        let mut w = [0u8; 4];
        w[..c.len()].copy_from_slice(c);
        sum.wrapping_add(u32::from_be_bytes(w))
    })
}

/// A font file of `tables`, in tag order, each padded to four bytes, with its checksums and
/// `head`'s checksum adjustment.
fn write_font(version: u32, tables: &BTreeMap<[u8; 4], Vec<u8>>) -> Option<Vec<u8>> {
    let n = u16::try_from(tables.len()).ok()?;
    let mut entry = 0u16;
    while (2u32 << entry) <= u32::from(n) {
        entry += 1;
    }
    let search = 16u16.checked_shl(u32::from(entry))?;
    let mut out = Vec::new();
    out.extend_from_slice(&version.to_be_bytes());
    for v in [n, search, entry, (n * 16).wrapping_sub(search)] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    let mut at = 12 + usize::from(n) * 16;
    let mut head_at = None;
    let mut bodies = Vec::new();
    for (tag, body) in tables {
        let mut body = body.clone();
        if tag == b"head" {
            // Zero while the file's checksum is summed.
            body.get_mut(8..12)?.fill(0);
            head_at = Some(at);
        }
        out.extend_from_slice(tag);
        out.extend_from_slice(&checksum(&body).to_be_bytes());
        out.extend_from_slice(&u32::try_from(at).ok()?.to_be_bytes());
        out.extend_from_slice(&u32::try_from(body.len()).ok()?.to_be_bytes());
        at = at.checked_add(body.len().div_ceil(4) * 4)?;
        bodies.push(body);
    }
    for body in bodies {
        let pad = body.len().div_ceil(4) * 4 - body.len();
        out.extend_from_slice(&body);
        out.extend(std::iter::repeat_n(0, pad));
    }
    let head_at = head_at?;
    let adjust = 0xB1B0_AFBAu32.wrapping_sub(checksum(&out));
    out.get_mut(head_at + 8..head_at + 12)?.copy_from_slice(&adjust.to_be_bytes());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A font file of `tables` as given, for tests.
    pub(crate) fn font(tables: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let map: BTreeMap<[u8; 4], Vec<u8>> = tables.iter().map(|(t, b)| (**t, b.clone())).collect();
        write_font(0x0001_0000, &map).unwrap()
    }

    #[test]
    fn format4_round_trips() {
        let map: BTreeMap<u32, u16> = [(0x20, 3), (0x41, 10), (0x42, 11), (0x43, 12), (0x61, 40), (0x2019, 7)].into_iter().collect();
        assert_eq!(read_subtable(&format4(&map).unwrap()).unwrap(), map);
        assert_eq!(read_subtable(&format12(&map).unwrap()).unwrap(), map);
    }

    #[test]
    fn a_font_with_nothing_to_take_out_stays() {
        let f = font(&[(b"head", vec![0; 54]), (b"glyf", vec![1, 2, 3])]);
        assert_eq!(slim(&f, true), None);
    }

    #[test]
    fn collections_and_cff_fonts_are_not_read() {
        let mut f = font(&[(b"GSUB", vec![0; 400]), (b"head", vec![0; 54])]);
        f[..4].copy_from_slice(b"OTTO");
        assert_eq!(slim(&f, true), None);
        f[..4].copy_from_slice(b"ttcf");
        assert_eq!(slim(&f, true), None);
    }

    #[test]
    fn a_damaged_directory_leaves_the_font() {
        let f = font(&[(b"GSUB", vec![0; 400]), (b"head", vec![0; 54])]);
        for cut in [3, 11, 20, 40, f.len() - 1] {
            let _ = slim(&f[..cut], true);
        }
        let mut wild = f.clone();
        wild[12 + 8..12 + 12].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(slim(&wild, true), None);
    }

    #[test]
    fn layout_tables_go_and_the_checksums_hold() {
        let f = font(&[(b"GSUB", vec![7; 400]), (b"GPOS", vec![8; 300]), (b"head", vec![0; 54]), (b"glyf", vec![1, 2, 3])]);
        let s = slim(&f, false).unwrap();
        let t = read_tables(&s).unwrap();
        assert_eq!(t.keys().copied().collect::<Vec<_>>(), vec![*b"glyf", *b"head"]);
        assert_eq!(checksum(&s), 0xB1B0_AFBA, "the whole file sums to the magic number");
    }
}
