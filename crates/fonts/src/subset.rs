//! Takes glyphs out of an embedded TrueType program.

use std::collections::HashSet;

use skrifa::raw::tables::{glyf::Glyph, loca::Loca};
use skrifa::raw::types::{GlyphId, Tag};
use skrifa::raw::{FontRef, TableProvider};

/// The tables a PDF reader uses for a program under a composite font, in the order of a directory.
/// Not `cmap`: the CIDs give the glyphs, and it would still say which characters the program had.
const TABLES: [&[u8; 4]; 13] = [b"OS/2", b"cvt ", b"fpgm", b"gasp", b"glyf", b"head", b"hhea", b"hmtx", b"loca", b"maxp", b"name", b"post", b"prep"];

/// The TrueType program `program` of a CIDFont without the glyphs that text of the glyphs `was` needs
/// and text of the glyphs `is` doesn't: their outlines go and their advances become 0. Every other glyph
/// keeps its id, outline and advance. Glyph names and the tables not in [`TABLES`] go as well. With it, the
/// glyphs that text of `was` and of `is` needs: also those that are only parts of others.
///
/// `None` when nothing goes, when the program can't be read, and when it has an outline or an advance
/// that text of `was` doesn't need: it is a whole font, where empty glyphs would point the removed ones
/// out.
pub fn without_glyphs(program: &[u8], was: &HashSet<u32>, is: &HashSet<u32>) -> Option<(Vec<u8>, HashSet<u32>, HashSet<u32>)> {
    let face = FontRef::new(program).ok()?;
    let (loca, glyf) = (face.loca(None).ok()?, face.glyf().ok()?.offset_data().as_bytes());
    let count = u32::from(face.maxp().ok()?.num_glyphs());
    // Outlines that overlap could make far more of them than the program holds.
    if !loca.all_offsets_are_ascending() || loca.len() < count as usize {
        return None;
    }
    let (was, is) = (drawn_with(&face, &loca, was, count)?, drawn_with(&face, &loca, is, count)?);
    let gone = |gid: u32| gid != 0 && was.contains(&gid) && !is.contains(&gid);
    let (mut outlines, mut offsets, mut changed) = (Vec::with_capacity(glyf.len()), vec![0u32], false);
    for gid in 0..count {
        let data = glyf.get(loca.get_raw(gid as usize)? as usize..loca.get_raw(gid as usize + 1)? as usize)?;
        if gone(gid) {
            changed |= !data.is_empty();
        } else if gid != 0 && !data.is_empty() && !was.contains(&gid) {
            return None;
        } else {
            outlines.extend_from_slice(data);
        }
        offsets.push(u32::try_from(outlines.len()).ok()?);
    }
    let long = face.head().ok()?.index_to_loc_format() != 0;
    let table = |tag: &[u8; 4]| face.table_data(Tag::new(tag)).map(|data| data.as_bytes());
    let hmtx = table(b"hmtx")?;
    let mut metrics = metrics(hmtx, usize::from(face.hhea().ok()?.number_of_h_metrics()), count, &was, gone, &mut changed)?;
    if !changed {
        return None;
    }
    let mut tables = Vec::new();
    for tag in TABLES {
        let Some(data) = table(tag) else { continue };
        let data = match tag {
            b"glyf" => std::mem::take(&mut outlines),
            b"loca" if long => offsets.iter().flat_map(|o| o.to_be_bytes()).collect(),
            // Short offsets count pairs of bytes, and every outline here came from between two of them.
            b"loca" => offsets.iter().flat_map(|o| ((o / 2) as u16).to_be_bytes()).collect(),
            b"head" => [data.get(..8)?, &[0; 4], data.get(12..)?].concat(),
            b"hmtx" => std::mem::take(&mut metrics),
            // `numberOfHMetrics`: every glyph has its own now.
            b"hhea" => [data.get(..34)?, &(count as u16).to_be_bytes()].concat(),
            // Version 3 has no glyph names.
            b"post" => [&[0, 3, 0, 0], data.get(4..32)?].concat(),
            _ => data.to_vec(),
        };
        tables.push((tag, data));
    }
    Some((sfnt(program.get(..4)?, &tables), was, is))
}

/// The glyphs of `text` the program has, with the ones they are drawn with.
fn drawn_with(face: &FontRef<'_>, loca: &Loca<'_>, text: &HashSet<u32>, count: u32) -> Option<HashSet<u32>> {
    let glyf = face.glyf().ok()?;
    let (mut all, mut todo) = (HashSet::new(), text.iter().copied().collect::<Vec<_>>());
    while let Some(gid) = todo.pop() {
        if gid < count
            && all.insert(gid)
            && let Some(Glyph::Composite(glyph)) = loca.get_glyf(GlyphId::new(gid), &glyf).ok()?
        {
            todo.extend(glyph.components().map(|c| c.glyph.to_u32()));
        }
    }
    Some(all)
}

/// `hmtx`, whose first `long` glyphs have an advance and the others share the last one, with an advance
/// and side bearing for each glyph: 0 for those that are `gone`, and `changed` when one of these had an
/// advance. `None` when it can't be read whole or has an advance for a glyph not in `was`: it is a whole
/// font's, and says nothing about the text.
fn metrics(hmtx: &[u8], long: usize, count: u32, was: &HashSet<u32>, gone: impl Fn(u32) -> bool, changed: &mut bool) -> Option<Vec<u8>> {
    let (full, bearings) = hmtx.split_at_checked(long.checked_mul(4)?)?;
    let (full, bearings) = (full.as_chunks::<4>().0, bearings.as_chunks::<2>().0);
    if long + bearings.len() < count as usize {
        return None;
    }
    let [a, b, ..] = *full.last()?;
    let mut out = Vec::with_capacity(count as usize * 4);
    for gid in 0..count {
        let at = gid as usize;
        let [c, d] = at.checked_sub(long).and_then(|i| bearings.get(i)).copied().unwrap_or_default();
        let metric = full.get(at).copied().unwrap_or([a, b, c, d]);
        let advances = !metric.starts_with(&[0, 0]);
        if gid != 0 && !was.contains(&gid) && advances {
            return None;
        }
        *changed |= gone(gid) && advances;
        out.extend(if gone(gid) { [0; 4] } else { metric });
    }
    Some(out)
}

/// The font file of `tables`, which are in the order of their tags.
fn sfnt(version: &[u8], tables: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let sum = |data: &[u8]| {
        data.chunks(4).fold(0u32, |sum, c| {
            let mut word = [0; 4];
            word.iter_mut().zip(c).for_each(|(a, b)| *a = *b);
            sum.wrapping_add(u32::from_be_bytes(word))
        })
    };
    let count = tables.len() as u16;
    let power = count.checked_ilog2().unwrap_or(0) as u16;
    let range = 16u16 << power;
    let mut out = version.to_vec();
    let mut head = None;
    out.extend([count, range, power, (count * 16).wrapping_sub(range)].iter().flat_map(|n| n.to_be_bytes()));
    let mut at = 12 + 16 * tables.len();
    for (tag, data) in tables {
        out.extend(*tag);
        out.extend([sum(data), at as u32, data.len() as u32].iter().flat_map(|n| n.to_be_bytes()));
        at += data.len().next_multiple_of(4);
    }
    for (tag, data) in tables {
        if *tag == b"head" {
            head = Some(out.len());
        }
        out.extend(data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    // `checkSumAdjustment`: 0 until here, as the sums count it.
    let adjustment = 0xB1B0_AFBAu32.wrapping_sub(sum(&out));
    if let Some(field) = head.and_then(|at| out.get_mut(at + 8..at + 12)) {
        field.copy_from_slice(&adjustment.to_be_bytes());
    }
    out
}
