use std::collections::BTreeMap;

use skrifa::raw::TableProvider;
use skrifa::{FontRef, GlyphId, MetadataProvider};

use super::{MAX_PARTS, Mismatch, merged_word_face};
use crate::word::{Refusal, WordFace, assemble, checksum, cmap, word_face};

fn words(out: &mut Vec<u8>, values: &[u16]) {
    for v in values {
        out.extend_from_slice(&v.to_be_bytes());
    }
}

/// A glyph of a synthetic program.
#[derive(Clone)]
enum G {
    /// No outline (a glyph a subset emptied, or a space).
    Empty,
    /// A triangle `size` units wide and high.
    Shape(u16),
    /// A composite of `(flags, glyph)` components; MORE_COMPONENTS is set on all but the last.
    Composite(Vec<(u16, u16)>),
}

/// A synthetic TrueType program: glyphs with their advances, a Unicode `cmap`, and the fields
/// a merge compares.
#[derive(Clone)]
struct Program {
    glyphs: Vec<(G, u16)>,
    cmap: Vec<(u32, u16)>,
    upem: u16,
    ascender: u16,
    /// The `OS/2` table's version.
    os2_version: u16,
    fs_type: u16,
    selection: u16,
    fpgm: Option<Vec<u8>>,
    win_ascent: u16,
    /// head xMin, yMin, xMax, yMax.
    bbox: [i16; 4],
    unicode_range: u16,
    /// hhea numberOfHMetrics; the glyphs past it share the last advance.
    long_metrics: u16,
}

impl Default for Program {
    fn default() -> Self {
        Program {
            glyphs: vec![(G::Shape(400), 500), (G::Shape(400), 500), (G::Empty, 600), (G::Empty, 250)],
            cmap: vec![(0x41, 1), (0x42, 2), (0x20, 3)],
            upem: 1000,
            ascender: 800,
            os2_version: 4,
            fs_type: 0,
            selection: 0x0040,
            fpgm: Some(vec![0xB0, 0x00, 0x2C, 0x00, 0x2D]),
            win_ascent: 900,
            bbox: [0, 0, 500, 700],
            unicode_range: 0x0001,
            long_metrics: 4,
        }
    }
}

fn shape(size: u16) -> Vec<u8> {
    let mut g = Vec::new();
    words(&mut g, &[1, 0, 0, size, size, 2, 0]);
    g.extend_from_slice(&[1, 1, 1]);
    words(&mut g, &[0, size, (size / 2).wrapping_neg(), 0, 0, size]);
    g
}

fn composite(parts: &[(u16, u16)]) -> Vec<u8> {
    let mut g = Vec::new();
    words(&mut g, &[0xFFFF, 0, 0, 500, 700]);
    for (i, &(flags, gid)) in parts.iter().enumerate() {
        let more = if i + 1 < parts.len() { 0x0020 } else { 0 };
        words(&mut g, &[flags | more, gid]);
        if flags & 0x0001 != 0 {
            words(&mut g, &[10, 20]);
        } else {
            g.extend_from_slice(&[10, 20]);
        }
        if flags & 0x0008 != 0 {
            words(&mut g, &[0x4000]);
        } else if flags & 0x0040 != 0 {
            words(&mut g, &[0x4000, 0x4000]);
        } else if flags & 0x0080 != 0 {
            words(&mut g, &[0x4000, 0, 0, 0x4000]);
        }
    }
    g
}

impl Program {
    fn data(g: &G) -> Vec<u8> {
        match g {
            G::Empty => Vec::new(),
            G::Shape(size) => shape(*size),
            G::Composite(parts) => composite(parts),
        }
    }

    fn tables(&self) -> BTreeMap<[u8; 4], Vec<u8>> {
        let n = self.glyphs.len() as u16;
        let mut t = BTreeMap::new();
        let mut head = Vec::new();
        words(&mut head, &[1, 0, 1, 0]);
        head.extend_from_slice(&[0; 4]);
        head.extend_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
        words(&mut head, &[0, self.upem]);
        head.extend_from_slice(&[0; 16]);
        let [x0, y0, x1, y1] = self.bbox.map(|v| v as u16);
        words(&mut head, &[x0, y0, x1, y1, 0, 8, 2, 1, 0]);
        t.insert(*b"head", head);
        let mut glyf = Vec::new();
        let mut loca = Vec::new();
        for (g, _) in &self.glyphs {
            loca.extend_from_slice(&(glyf.len() as u32).to_be_bytes());
            glyf.extend(Program::data(g));
            glyf.resize(glyf.len().div_ceil(4) * 4, 0);
        }
        loca.extend_from_slice(&(glyf.len() as u32).to_be_bytes());
        t.insert(*b"glyf", glyf);
        t.insert(*b"loca", loca);
        let mut hhea = Vec::new();
        words(&mut hhea, &[1, 0, self.ascender, (-200i16) as u16, 0, 700, 0, 0, 500, 1, 0, 0, 0, 0, 0, 0, 0, self.long_metrics]);
        t.insert(*b"hhea", hhea);
        let mut hmtx = Vec::new();
        for (i, (_, advance)) in self.glyphs.iter().enumerate() {
            if i < usize::from(self.long_metrics) {
                words(&mut hmtx, &[*advance]);
            }
            words(&mut hmtx, &[i as u16 * 3]);
        }
        t.insert(*b"hmtx", hmtx);
        let mut maxp = Vec::new();
        words(&mut maxp, &[1, 0, n, 3, 1, 6, 2, 2, 0, 0, 1, 0, 16, 5, 2, 1]);
        t.insert(*b"maxp", maxp);
        let mut os2 = vec![0u8; 96];
        let mut put = |at: usize, v: u16| os2[at..at + 2].copy_from_slice(&v.to_be_bytes());
        put(0, self.os2_version);
        put(4, 400);
        put(6, 5);
        put(8, self.fs_type);
        put(44, self.unicode_range);
        put(62, self.selection);
        put(68, 800);
        put(70, (-200i16) as u16);
        put(74, self.win_ascent);
        put(76, 300);
        t.insert(*b"OS/2", os2);
        if let Some(fpgm) = &self.fpgm {
            t.insert(*b"fpgm", fpgm.clone());
        }
        let map: BTreeMap<u32, u16> = self.cmap.iter().copied().collect();
        t.insert(*b"cmap", cmap(&map).unwrap());
        t
    }

    fn bytes(&self) -> Vec<u8> {
        assemble(&self.tables())
    }
}

/// The first part of a font split in two: it draws `A` and `D`, and its `B` was emptied.
fn part_a() -> Program {
    Program {
        glyphs: vec![(G::Shape(400), 500), (G::Shape(400), 500), (G::Empty, 600), (G::Empty, 250), (G::Shape(250), 550)],
        cmap: vec![(0x41, 1), (0x42, 2), (0x20, 3), (0x44, 4)],
        long_metrics: 5,
        ..Program::default()
    }
}

/// The second part: it draws `A` too, `B`, and a composite `C` of `B` and a mark only it has, and
/// not `D`; the glyphs past `A` and `B` are numbered differently from the first part's.
fn part_b() -> Program {
    Program {
        glyphs: vec![
            (G::Shape(300), 500),
            (G::Shape(350), 480),
            (G::Shape(200), 700),
            (G::Empty, 250),
            (G::Shape(100), 720),
            // Past numberOfHMetrics: its advance is the last long one, 720.
            (G::Composite(vec![(0x0003, 2), (0x0002 | 0x0008, 4)]), 0),
        ],
        cmap: vec![(0x41, 1), (0x42, 2), (0x20, 3), (0x43, 5)],
        long_metrics: 5,
        ..Program::default()
    }
}

fn merge(parts: &[Program]) -> Result<WordFace, Refusal> {
    let bytes: Vec<Vec<u8>> = parts.iter().map(Program::bytes).collect();
    let refs: Vec<&[u8]> = bytes.iter().map(Vec::as_slice).collect();
    merged_word_face(&refs, "Synthetic Light", true)
}

/// Glyph `gid`'s data in `font`, `len` bytes of it (a glyph is padded after its data).
fn glyph_data(font: &FontRef<'_>, gid: u32, len: usize) -> Vec<u8> {
    let loca = font.loca(None).unwrap();
    let glyf = font.table_data(skrifa::raw::types::Tag::new(b"glyf")).unwrap();
    let (start, end) = (loca.get_raw(gid as usize).unwrap() as usize, loca.get_raw(gid as usize + 1).unwrap() as usize);
    assert!(end - start >= len && end - start < len + 4, "glyph {gid}: {} bytes for {len}", end - start);
    glyf.as_bytes()[start..start + len].to_vec()
}

#[test]
fn a_font_split_across_two_programs_merges_into_one_that_draws_all_its_text() {
    // Neither part alone draws "ABCD".
    for part in [part_a(), part_b()] {
        let face = word_face(&part.bytes(), "Synthetic Light", true).unwrap();
        assert!(!crate::embedding::covers(&face.bytes, "ABCD"));
    }
    let face = merge(&[part_a(), part_b()]).unwrap();
    assert!(crate::embedding::covers(&face.bytes, "A BCD"));
    let font = FontRef::new(&face.bytes).unwrap();
    let charmap = font.charmap();
    let gid = |c: char| charmap.map(c).unwrap().to_u32();
    // Each character drawn by the program that has its outline, with that program's advance.
    let triangle = shape(400).len();
    assert_eq!(glyph_data(&font, gid('A'), triangle), shape(400), "A from the first part that draws it");
    assert_eq!(glyph_data(&font, gid('D'), triangle), shape(250), "D from the first part");
    assert_eq!(glyph_data(&font, gid('B'), triangle), shape(200), "B from the second part");
    let advances = font.glyph_metrics(skrifa::instance::Size::unscaled(), skrifa::instance::LocationRef::default());
    assert_eq!(advances.advance_width(GlyphId::new(gid('A'))), Some(500.0));
    assert_eq!(advances.advance_width(GlyphId::new(gid('B'))), Some(700.0));
    assert_eq!(advances.advance_width(GlyphId::new(gid('C'))), Some(720.0), "an advance past numberOfHMetrics");
    assert_eq!(advances.advance_width(GlyphId::new(gid('D'))), Some(550.0));
    assert_eq!(advances.advance_width(GlyphId::new(gid(' '))), Some(250.0));
    // Only the glyphs the text and its composites use, renumbered.
    assert_eq!(font.maxp().unwrap().num_glyphs(), 7, ".notdef, space, A, B, C, C's mark and D");
    assert_eq!(font.hhea().unwrap().number_of_h_metrics(), 7);
    assert_eq!(checksum(&face.bytes), 0xB1B0_AFBA);
}

#[test]
fn a_composite_glyph_names_its_components_by_their_new_ids() {
    let face = merge(&[part_a(), part_b()]).unwrap();
    let font = FontRef::new(&face.bytes).unwrap();
    let charmap = font.charmap();
    let (b, c) = (charmap.map('B').unwrap().to_u32(), charmap.map('C').unwrap().to_u32());
    let data = glyph_data(&font, c, composite(&[(0x0003, 0), (0x000A, 0)]).len());
    // Component records: flags, glyph id, then arguments (words here) and the scale.
    assert_eq!(u32::from(u16::from_be_bytes([data[12], data[13]])), b, "the first component is B, renumbered");
    let second = 10 + 4 + 4;
    assert_eq!(u16::from_be_bytes([data[second], data[second + 1]]) & 0x0020, 0, "the last component");
    let mark = u16::from_be_bytes([data[second + 2], data[second + 3]]);
    assert_ne!(mark, 4, "the mark's old id is not its new one");
    assert_eq!(glyph_data(&font, u32::from(mark), shape(100).len()), shape(100), "the mark's outline, under its new id");
}

#[test]
fn programs_that_are_not_one_face_are_not_merged() {
    let differ = |change: fn(&mut Program)| {
        let mut b = part_b();
        change(&mut b);
        merge(&[part_a(), b])
    };
    assert!(differ(|_| {}).is_ok());
    assert_eq!(differ(|p| p.upem = 2048), Err(Refusal::Unmergeable(Mismatch::UnitsPerEm)));
    assert_eq!(differ(|p| p.ascender = 900), Err(Refusal::Unmergeable(Mismatch::VerticalMetrics)));
    assert_eq!(differ(|p| p.fs_type = 0x0008), Err(Refusal::Unmergeable(Mismatch::Permissions)));
    assert_eq!(differ(|p| p.selection = 0x0020), Err(Refusal::Unmergeable(Mismatch::Style)));
    assert_eq!(differ(|p| p.fpgm = Some(vec![0xB0, 0x01])), Err(Refusal::Unmergeable(Mismatch::Hinting)));
    assert_eq!(differ(|p| p.fpgm = None), Err(Refusal::Unmergeable(Mismatch::Hinting)));
    let why = Refusal::Unmergeable(Mismatch::Permissions).to_string();
    assert!(why.contains("can't be merged") && why.contains("fsType"), "{why}");
}

#[test]
fn a_merge_keeps_the_programs_licence() {
    let licensed = |fs_type: u16| {
        let (a, b) = (Program { fs_type, ..part_a() }, Program { fs_type, ..part_b() });
        (merge(&[a.clone(), b.clone()]), merged_word_face(&[&a.bytes(), &b.bytes()], "Synthetic", false))
    };
    assert_eq!(licensed(0x0100).0, Err(Refusal::NoSubsetting), "a subset of a font that may not be subset");
    assert_eq!(licensed(0x0100).1, Err(Refusal::NoSubsetting), "a merge subsets even whole programs");
    assert!(licensed(0x0000).1.is_ok(), "whole programs that may be subset are merged");
    assert_eq!(licensed(0x0004).0, Err(Refusal::PreviewAndPrint));
    assert_eq!(licensed(0x0002).0, Err(Refusal::Restricted));
    assert_eq!(licensed(0x0200).0, Err(Refusal::BitmapOnly));
    assert_eq!(licensed(0x000C).0, Err(Refusal::PreviewAndPrint), "a version 4 table's usage bits are exclusive");
    let legacy = |p: Program| Program { os2_version: 2, fs_type: 0x000C, ..p };
    assert!(merge(&[legacy(part_a()), legacy(part_b())]).is_ok(), "of several usage bits of a version 2 table the least restrictive counts");
    let face = merge(&[Program { fs_type: 0x0008, ..part_a() }, Program { fs_type: 0x0008, ..part_b() }]).unwrap();
    assert_eq!(FontRef::new(&face.bytes).unwrap().os2().unwrap().fs_type(), 0x0008, "the licence is written as it is");
}

#[test]
fn extremes_over_the_glyphs_take_the_extreme_over_the_programs() {
    let a = Program { bbox: [-50, -100, 500, 600], win_ascent: 900, unicode_range: 0x0001, ..part_a() };
    let b = Program { bbox: [-80, -300, 800, 700], win_ascent: 950, unicode_range: 0x0004, ..part_b() };
    let face = merge(&[a, b]).unwrap();
    let font = FontRef::new(&face.bytes).unwrap();
    let head = font.head().unwrap();
    assert_eq!((head.x_min(), head.y_min(), head.x_max(), head.y_max()), (-80, -300, 800, 700));
    let os2 = font.os2().unwrap();
    assert_eq!(os2.us_win_ascent(), 950);
    assert_eq!(os2.ul_unicode_range_1(), 0x0005);
    assert_eq!((os2.us_first_char_index(), os2.us_last_char_index()), (0x20, 0x44));
}

#[test]
fn too_many_programs_are_not_merged() {
    let bytes = part_a().bytes();
    let refs: Vec<&[u8]> = std::iter::repeat_n(bytes.as_slice(), MAX_PARTS + 1).collect();
    assert_eq!(merged_word_face(&refs, "Synthetic", true), Err(Refusal::TooLarge));
    assert!(merged_word_face(&refs[..MAX_PARTS], "Synthetic", true).is_ok());
    assert_eq!(merged_word_face(&[], "Synthetic", true), Err(Refusal::Unreadable));
}

#[test]
fn a_composite_that_contains_itself_or_a_missing_glyph_is_refused() {
    let mut b = part_b();
    b.glyphs[5] = (G::Composite(vec![(0x0002, 2), (0x0002, 5)]), 720);
    assert_eq!(merge(&[part_a(), b.clone()]), Err(Refusal::Inconsistent));
    b.glyphs[5] = (G::Composite(vec![(0x0002, 99)]), 720);
    assert_eq!(merge(&[part_a(), b]), Err(Refusal::Inconsistent), "a component past the glyphs");
}

#[test]
fn hostile_programs_never_panic_a_merge() {
    let (a, b) = (part_a().bytes(), part_b().bytes());
    let check = |x: &[u8], y: &[u8]| {
        let result = std::panic::catch_unwind(|| merged_word_face(&[x, y], "Synthetic", true));
        let Ok(result) = result else { panic!("merged_word_face panicked on {} and {} bytes", x.len(), y.len()) };
        if let Ok(face) = result {
            let font = FontRef::new(&face.bytes).unwrap();
            let glyphs = u32::from(font.maxp().unwrap().num_glyphs());
            assert!(font.charmap().mappings().next().is_some());
            assert!(font.charmap().mappings().all(|(_, g)| g.to_u32() < glyphs));
        }
    };
    for len in 0..b.len() {
        check(&a, &b[..len]);
        check(&b[..len], &a);
    }
    for at in 0..b.len() {
        for bit in [0x01u8, 0x10, 0x80, 0xFF] {
            let mut flipped = b.clone();
            flipped[at] ^= bit;
            check(&a, &flipped);
            check(&flipped, &a);
        }
    }
    for at in (12..12 + 16 * 10).step_by(4) {
        let mut huge = b.clone();
        if let Some(d) = huge.get_mut(at..at + 4) {
            d.copy_from_slice(&u32::MAX.to_be_bytes());
        }
        check(&a, &huge);
    }
}
