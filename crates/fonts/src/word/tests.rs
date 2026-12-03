use std::collections::BTreeMap;

use skrifa::raw::{FontRead, TableProvider};
use skrifa::{FontRef, MetadataProvider};

use super::*;

fn be16(out: &mut Vec<u8>, values: &[u16]) {
    for v in values {
        out.extend_from_slice(&v.to_be_bytes());
    }
}

/// The parts of a minimal synthetic TrueType font: `.notdef`, a triangle and an empty glyph.
struct Font {
    /// The `OS/2` table's version.
    os2_version: u16,
    fs_type: u16,
    selection: u16,
    /// `(character, glyph)` pairs of its Windows Unicode BMP `cmap`; none: no `cmap`.
    cmap: Vec<(u16, u16)>,
    os2_len: usize,
    cff: bool,
    /// loca's offsets (halved, short format).
    loca: [u16; 4],
}

impl Default for Font {
    fn default() -> Self {
        Font { os2_version: 4, fs_type: 0, selection: 0x0040, cmap: vec![(0x41, 1), (0x20, 2)], os2_len: 96, cff: false, loca: [0, 0, 15, 15] }
    }
}

impl Font {
    fn tables(&self) -> BTreeMap<[u8; 4], Vec<u8>> {
        let mut t = BTreeMap::new();
        let mut head = Vec::new();
        be16(&mut head, &[1, 0, 1, 0]);
        head.extend_from_slice(&[0; 4]);
        head.extend_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
        be16(&mut head, &[0, 1000]);
        head.extend_from_slice(&[0; 16]);
        be16(&mut head, &[0, 0, 500, 700, 0, 8, 2, 0, 0]);
        t.insert(*b"head", head);
        let mut hhea = Vec::new();
        be16(&mut hhea, &[1, 0, 800, (-200i16) as u16, 0, 600, 0, 0, 500, 1, 0, 0, 0, 0, 0, 0, 0, 3]);
        t.insert(*b"hhea", hhea);
        let mut maxp = vec![0, 1, 0, 0];
        be16(&mut maxp, &[3, 3, 1, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0]);
        t.insert(*b"maxp", maxp);
        let mut hmtx = Vec::new();
        be16(&mut hmtx, &[500, 0, 600, 0, 250, 0]);
        t.insert(*b"hmtx", hmtx);
        let mut os2 = vec![0u8; self.os2_len];
        let mut put = |at: usize, v: u16| {
            if let Some(d) = os2.get_mut(at..at + 2) {
                d.copy_from_slice(&v.to_be_bytes());
            }
        };
        put(0, self.os2_version);
        put(4, 400);
        put(6, 5);
        put(8, self.fs_type);
        put(62, self.selection);
        t.insert(*b"OS/2", os2);
        if self.cff {
            t.insert(*b"CFF ", vec![1, 0, 4, 1]);
        } else {
            // One contour of three on-curve points, coordinates as words.
            let mut glyph = Vec::new();
            be16(&mut glyph, &[1, 0, 0, 500, 700, 2, 0]);
            glyph.extend_from_slice(&[1, 1, 1]);
            be16(&mut glyph, &[0, 500, (-250i16) as u16, 0, 0, 700]);
            glyph.push(0);
            t.insert(*b"glyf", glyph);
            let mut loca = Vec::new();
            be16(&mut loca, &self.loca);
            t.insert(*b"loca", loca);
        }
        if !self.cmap.is_empty() {
            let map: BTreeMap<u32, u16> = self.cmap.iter().map(|&(c, g)| (u32::from(c), g)).collect();
            t.insert(*b"cmap", super::cmap(&map).unwrap_or_default());
        }
        t
    }

    fn bytes(&self) -> Vec<u8> {
        assemble(&self.tables())
    }
}

fn face(fs_type: u16) -> Result<WordFace, Refusal> {
    word_face(&Font { fs_type, ..Font::default() }.bytes(), "Synthetic Light", true)
}

#[test]
fn an_installable_truetype_program_becomes_a_standalone_named_font() {
    let face = face(0).unwrap();
    let font = FontRef::new(&face.bytes).unwrap();
    for tag in [b"cmap", b"glyf", b"head", b"hhea", b"hmtx", b"loca", b"maxp", b"name", b"OS/2", b"post"] {
        assert!(font.table_data(skrifa::raw::types::Tag::new(tag)).is_some(), "{}", String::from_utf8_lossy(tag));
    }
    assert_eq!(font.charmap().map('A').map(|g| g.to_u32()), Some(1));
    assert_eq!(font.charmap().map(' ').map(|g| g.to_u32()), Some(2));
    let family = font.localized_strings(skrifa::string::StringId::FAMILY_NAME).next().unwrap().to_string();
    assert_eq!(family, "Synthetic Light");
    let style = font.localized_strings(skrifa::string::StringId::SUBFAMILY_NAME).next().unwrap().to_string();
    assert_eq!(style, "Regular");
    assert_eq!(font.post().unwrap().version(), skrifa::raw::types::Version16Dot16::VERSION_3_0);
    // The whole font sums to the magic number once head's adjustment is in (OpenType, "head").
    assert_eq!(checksum(&face.bytes), 0xB1B0_AFBA);
    assert_eq!((face.bold, face.italic), (false, false));
}

#[test]
fn a_font_whose_licence_forbids_editable_embedding_is_refused() {
    assert!(face(0x0000).is_ok(), "installable");
    assert!(face(0x0008).is_ok(), "editable");
    assert_eq!(face(0x0004), Err(Refusal::PreviewAndPrint));
    assert_eq!(face(0x0002), Err(Refusal::Restricted));
    assert_eq!(face(0x0001), Err(Refusal::NoPermissions), "the reserved bit alone grants nothing");
    let legacy = |fs_type| word_face(&Font { os2_version: 2, fs_type, ..Font::default() }.bytes(), "Synthetic", true);
    assert!(legacy(0x000C).is_ok(), "of several usage bits of a version 2 table the least restrictive counts");
    assert_eq!(face(0x000C), Err(Refusal::PreviewAndPrint), "from version 3 the usage bits are exclusive");
    assert_eq!(face(0x000A), Err(Refusal::Restricted), "and of several the most restrictive counts");
    assert_eq!(legacy(0x0006), Err(Refusal::PreviewAndPrint));
    assert_eq!(face(0x0006), Err(Refusal::Restricted));
    assert_eq!(face(0x0200), Err(Refusal::BitmapOnly));
    assert_eq!(face(0x0208), Err(Refusal::BitmapOnly));
    assert_eq!(face(0x0100), Err(Refusal::NoSubsetting), "a subset of a font that may not be subset");
    let whole = word_face(&Font { fs_type: 0x0100, ..Font::default() }.bytes(), "Synthetic", false);
    assert!(whole.is_ok(), "the whole font may be embedded");
}

#[test]
fn a_font_without_readable_permissions_is_refused() {
    let mut tables = Font::default().tables();
    tables.remove(b"OS/2");
    assert_eq!(word_face(&assemble(&tables), "Synthetic", true), Err(Refusal::NoPermissions));
    assert_eq!(word_face(&Font { os2_len: 60, ..Font::default() }.bytes(), "Synthetic", true), Err(Refusal::NoPermissions));
}

#[test]
fn letters_that_need_contextual_shaping_are_not_mapped() {
    // The rebuilt font has no GSUB: Arabic text set in it would show its letters unjoined.
    let font = Font { cmap: vec![(0x41, 1), (0x0628, 1), (0x0915, 1), (0x20, 2)], ..Font::default() };
    let face = word_face(&font.bytes(), "Synthetic", true).unwrap();
    let charmap = FontRef::new(&face.bytes).unwrap().charmap();
    assert_eq!(charmap.map('A').map(|g| g.to_u32()), Some(1));
    assert_eq!(charmap.map('\u{0628}'), None, "Arabic beh");
    assert_eq!(charmap.map('\u{0915}'), None, "Devanagari ka");
    let arabic = Font { cmap: vec![(0x0628, 1), (0x0644, 1)], ..Font::default() };
    assert_eq!(word_face(&arabic.bytes(), "Synthetic", true), Err(Refusal::NoUnicode));
}

#[test]
fn a_character_whose_glyph_a_subset_emptied_is_not_mapped() {
    // Glyph 2 has no outline: right for a space, wrong for a letter the subset dropped.
    let font = Font { cmap: vec![(0x20, 2), (0x41, 1), (0x42, 2), (0xA0, 2)], ..Font::default() };
    let face = word_face(&font.bytes(), "Synthetic", true).unwrap();
    let charmap = FontRef::new(&face.bytes).unwrap().charmap();
    assert_eq!(charmap.map('A').map(|g| g.to_u32()), Some(1));
    assert_eq!(charmap.map(' ').map(|g| g.to_u32()), Some(2));
    assert_eq!(charmap.map('\u{a0}').map(|g| g.to_u32()), Some(2));
    assert_eq!(charmap.map('B'), None, "a letter drawn by an empty glyph");
}

#[test]
fn a_soft_hyphen_a_subset_did_not_draw_is_drawn_with_its_hyphen() {
    // The PDF drew a line-end hyphen with `-`; the subset emptied its own soft hyphen glyph.
    let font = Font { cmap: vec![(0x2D, 1), (0xAD, 2), (0x20, 2)], ..Font::default() };
    let face = word_face(&font.bytes(), "Synthetic", true).unwrap();
    assert_eq!(FontRef::new(&face.bytes).unwrap().charmap().map('\u{ad}').map(|g| g.to_u32()), Some(1));
    // A font without a hyphen maps no soft hyphen.
    let face = word_face(&Font::default().bytes(), "Synthetic", true).unwrap();
    assert_eq!(FontRef::new(&face.bytes).unwrap().charmap().map('\u{ad}'), None);
}

#[test]
fn cff_outlines_are_not_embedded() {
    assert_eq!(word_face(&Font { cff: true, ..Font::default() }.bytes(), "Synthetic", true), Err(Refusal::NotTrueType));
}

#[test]
fn a_program_that_maps_no_unicode_is_refused() {
    assert_eq!(word_face(&Font { cmap: Vec::new(), ..Font::default() }.bytes(), "Synthetic", true), Err(Refusal::NoUnicode));
    // A mapping to a glyph the program doesn't have is no mapping.
    assert_eq!(word_face(&Font { cmap: vec![(0x41, 9)], ..Font::default() }.bytes(), "Synthetic", true), Err(Refusal::NoUnicode));
}

#[test]
fn glyph_locations_out_of_order_or_past_the_outlines_are_refused() {
    assert_eq!(word_face(&Font { loca: [0, 15, 0, 15], ..Font::default() }.bytes(), "Synthetic", true), Err(Refusal::Inconsistent));
    assert_eq!(word_face(&Font { loca: [0, 0, 15, 99], ..Font::default() }.bytes(), "Synthetic", true), Err(Refusal::Inconsistent));
}

#[test]
fn the_style_comes_from_the_fonts_own_selection_flags() {
    let styled = |selection| word_face(&Font { selection, ..Font::default() }.bytes(), "Synthetic", true).unwrap();
    let bold = styled(0x0020);
    assert_eq!((bold.bold, bold.italic), (true, false));
    let font = FontRef::new(&bold.bytes).unwrap();
    let style = font.localized_strings(skrifa::string::StringId::SUBFAMILY_NAME).next().unwrap().to_string();
    assert_eq!(style, "Bold");
    let both = styled(0x0021);
    assert_eq!((both.bold, both.italic), (true, true));
}

#[test]
fn a_name_word_cannot_use_is_refused() {
    let bytes = Font::default().bytes();
    assert_eq!(word_face(&bytes, " ", true), Err(Refusal::BadName));
    assert_eq!(word_face(&bytes, &"N".repeat(MAX_FAMILY + 1), true), Err(Refusal::BadName));
    assert_eq!(word_face(&bytes, "Tab\tName", true), Err(Refusal::BadName));
    assert!(word_face(&bytes, &"N".repeat(MAX_FAMILY), true).is_ok());
}

#[test]
fn characters_past_the_basic_plane_get_a_full_repertoire_subtable() {
    let map: BTreeMap<u32, u16> = [(0x41, 1), (0x1_F600, 1), (0x1_F601, 3)].into_iter().collect();
    let table = cmap(&map).unwrap();
    let mut tables = Font::default().tables();
    tables.insert(*b"cmap", table);
    // A glyph past the three the font has is dropped; the others map.
    let face = word_face(&assemble(&tables), "Synthetic", true).unwrap();
    let font = FontRef::new(&face.bytes).unwrap();
    assert_eq!(font.charmap().map('A').map(|g| g.to_u32()), Some(1));
    assert_eq!(font.charmap().map('\u{1F600}').map(|g| g.to_u32()), Some(1));
    assert_eq!(font.charmap().map('\u{1F601}').map(|g| g.to_u32()), None);
}

#[test]
fn a_cmap_too_large_for_its_format_is_not_written() {
    // Every other character, each its own format 4 segment: past the subtable's 16-bit length.
    let map: BTreeMap<u32, u16> = (0..9000u32).map(|i| (i * 2 + 1, 1)).collect();
    assert_eq!(cmap(&map), None);
}

#[test]
fn a_dense_range_of_unordered_glyphs_is_listed() {
    // 9,000 consecutive characters, each glyph out of step with its neighbour's: a segment each
    // would pass the subtable's 16-bit length; one listing them fits.
    let map: BTreeMap<u32, u16> = (0..9000u32).map(|i| (0x4E00 + i, 1 + ((i * 7919) % 30_000) as u16)).collect();
    let table = cmap(&map).unwrap();
    let cmap = skrifa::raw::tables::cmap::Cmap::read(skrifa::raw::FontData::new(&table)).unwrap();
    for (&cp, &gid) in &map {
        assert_eq!(cmap.map_codepoint(cp).map(|g| g.to_u32()), Some(u32::from(gid)), "U+{cp:04X}");
    }
    assert_eq!(cmap.map_codepoint(0x4E00 + 9000u32), None);
    // Glyphs that follow their characters still go through idDelta alone, and both mix.
    let mut mixed: BTreeMap<u32, u16> = (0x20..0x7Fu32).map(|c| (c, (c - 0x1D) as u16)).collect();
    mixed.extend(map.iter().map(|(&c, &g)| (c, g)));
    let table = super::cmap(&mixed).unwrap();
    let cmap = skrifa::raw::tables::cmap::Cmap::read(skrifa::raw::FontData::new(&table)).unwrap();
    assert!(mixed.iter().all(|(&cp, &gid)| cmap.map_codepoint(cp).map(|g| g.to_u32()) == Some(u32::from(gid))));
}

#[test]
fn hostile_programs_never_panic() {
    let bytes = Font::default().bytes();
    let check = |b: &[u8]| {
        let result = std::panic::catch_unwind(|| word_face(b, "Synthetic", true));
        let Ok(result) = result else { panic!("word_face panicked on {} bytes", b.len()) };
        if let Ok(face) = result {
            assert!(FontRef::new(&face.bytes).is_ok_and(|f| f.charmap().mappings().next().is_some()));
        }
    };
    for len in 0..bytes.len() {
        check(bytes.get(..len).unwrap());
    }
    for at in 0..bytes.len() {
        for bit in [0x01u8, 0x10, 0x80, 0xFF] {
            let mut flipped = bytes.clone();
            flipped[at] ^= bit;
            check(&flipped);
        }
    }
    // Sizes and offsets in the table directory past the end.
    for at in (12..12 + 16 * 10).step_by(4) {
        let mut huge = bytes.clone();
        if let Some(d) = huge.get_mut(at..at + 4) {
            d.copy_from_slice(&u32::MAX.to_be_bytes());
        }
        check(&huge);
    }
    check(&vec![0u8; MAX_PROGRAM + 1]);
}
