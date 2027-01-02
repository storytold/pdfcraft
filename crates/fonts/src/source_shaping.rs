//! Shaping an explicitly selected source/document face, with OpenType features and UAX #9.
use harfrust::{BufferClusterLevel, Direction, ShapeOptions, ShaperData, UnicodeBuffer};
use skrifa::raw::TableProvider;
use skrifa::{FontRef, GlyphId};
use unicode_bidi::{Level, ParagraphBidiInfo};

#[derive(Clone, Debug)]
pub struct ShapedGlyph {
    pub id: GlyphId,
    pub position: [f64; 2],
    pub text: String,
}
#[derive(Clone, Debug)]
pub struct ShapedRun {
    pub glyphs: Vec<ShapedGlyph>,
    pub advance: f64,
}

/// Complex scripts/marks require shaping instead of independently encoding characters.
pub fn required(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(u32::from(c), 0x0300..=0x036f | 0x0590..=0x0fff | 0x1780..=0x17ff | 0x200c..=0x200f | 0x202a..=0x202e | 0x2066..=0x2069))
}

/// Whether a Thai source program retains its mark positioning.
/// Character coverage alone does not show that stacked vowels and tones can be laid out.
/// OpenType Thai requires `mark`/`mkmk` (GPOS); `ccmp` substitution (GSUB) is optional.
pub fn has_thai_layout(bytes: &[u8]) -> bool {
    FontRef::new(bytes).is_ok_and(|f| positions_thai_marks(&f))
}

/// Whether the GPOS features the shaper uses for Thai include `mark` or `mkmk`. The selection is
/// HarfRust's, through the same read-fonts calls: the `thai` script, else `DFLT`, `dflt` or
/// `latn` (`ScriptList::select`); then, given no language, a language system tagged `dflt`,
/// else the script's default one. Marks under a script or language it doesn't select don't
/// count, nor does a GPOS with only kerning.
fn positions_thai_marks(face: &FontRef) -> bool {
    use skrifa::Tag;
    let Ok(gpos) = face.gpos() else { return false };
    let (Ok(scripts), Ok(features)) = (gpos.script_list(), gpos.feature_list()) else { return false };
    let records = features.feature_records();
    let marks = |index: u16| records.get(usize::from(index)).is_some_and(|r| r.feature_tag() == *b"mark" || r.feature_tag() == *b"mkmk");
    let Some(selected) = scripts.select(&[Tag::new(b"thai")]) else { return false };
    let Ok(script) = scripts.get(selected.index) else { return false };
    let language = match script.lang_sys_index_for_tag(Tag::new(b"dflt")) {
        Some(index) => script.lang_sys(index).ok().map(|l| l.element),
        None => script.default_lang_sys().transpose().ok().flatten(),
    };
    let Some(language) = language else { return false };
    language.feature_indices().iter().any(|i| marks(i.get()))
        || (language.required_feature_index() != 0xFFFF && marks(language.required_feature_index()))
}

/// What a face's own tables do with Thai vowels and tone marks, read once from its program, for a
/// shaper that lays text out in it as it is (an editor drawing typed text in a source subset).
///
/// A subset keeps only the glyphs its document drew, and a producer may drop its layout tables
/// (Chromium and Edge print subsets with no GSUB, GPOS or GDEF). Shaped from what is left, a tone
/// mark on an upper vowel takes the nominal glyph, which such a face draws low, over the vowel; or,
/// when only a substituted form of the mark was drawn, the cmap has no glyph for it at all and the
/// shaper draws nothing (#10957). The page draws the glyphs it chose, so it shows them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ThaiMarks {
    /// The cmap has Thai letters or marks. The baht sign does not count.
    pub has_thai: bool,
    /// Bit `c - U+0E30` for each Thai mark the cmap maps.
    mapped: u32,
    /// Bit `c - U+F700` for each legacy Windows presentation form (U+F700–U+F71A) the cmap maps.
    pua: u32,
    /// GPOS `mark`/`mkmk` for Thai ([`has_thai_layout`]).
    positioned: bool,
    /// A GSUB table: a shaper then uses it instead of the presentation forms.
    substitutes: bool,
}

impl ThaiMarks {
    /// The summary of program `bytes`; one that doesn't parse maps nothing.
    pub fn of(bytes: &[u8]) -> ThaiMarks {
        use skrifa::MetadataProvider as _;
        let Ok(face) = FontRef::new(bytes) else { return ThaiMarks::default() };
        let charmap = face.charmap();
        let has = |c: u32| char::from_u32(c).and_then(|c| charmap.map(c)).is_some_and(|g| g != GlyphId::NOTDEF);
        let bits = |from: u32, count: u32| (0..count).filter(|i| has(from + i)).fold(0u32, |bits, i| bits | (1 << i));
        ThaiMarks {
            has_thai: (0x0e01..=0x0e3a).chain(0x0e40..=0x0e4e).any(has),
            mapped: bits(0x0e30, 0x1f),
            pua: bits(0xf700, 0x1b),
            positioned: positions_thai_marks(&face),
            substitutes: face.gsub().is_ok(),
        }
    }

    /// Whether the face, shaping `text` with its own tables, draws each of `text`'s Thai vowels
    /// and tone marks where it goes: it has a glyph for every one, and either positions them
    /// (GPOS) or is a legacy face whose shaper takes the presentation forms that `text` needs
    /// (no GSUB, and those forms mapped). Text without Thai marks needs neither.
    pub fn places(&self, text: &str) -> bool {
        let marks = || text.chars().filter(|&c| needs_thai_positioning(c));
        if marks().next().is_none() {
            return true;
        }
        let mapped = |c: char| u32::from(c).checked_sub(0x0e30).is_some_and(|bit| bit < 32 && self.mapped & (1 << bit) != 0);
        let pua = |c: char| u32::from(c).checked_sub(0xf700).is_some_and(|bit| bit < 32 && self.pua & (1 << bit) != 0);
        // The shaper splits Sara Am into Nikhahit and Sara Aa.
        let covered = marks().all(|c| mapped(c) && (c != '\u{0e33}' || (mapped('\u{0e4d}') && mapped('\u{0e32}'))));
        covered && (self.positioned || (!self.substitutes && self.pua != 0 && crate::pdf::require_pua(pua, text).is_ok()))
    }
}

fn needs_thai_positioning(c: char) -> bool {
    c == '\u{0e33}' || crate::pdf::is_thai_mark(c)
}

pub fn shape(bytes: &[u8], text: &str) -> Result<ShapedRun, String> {
    shape_inner(bytes, text, false)
}

/// Only used after the PDF adapter has verified legacy Thai PUA glyph mappings.
pub(crate) fn shape_legacy_thai(bytes: &[u8], text: &str) -> Result<ShapedRun, String> {
    shape_inner(bytes, text, true)
}

fn shape_inner(bytes: &[u8], text: &str, legacy_thai: bool) -> Result<ShapedRun, String> {
    if text.len() > 262_144 || text.contains(['\n', '\r']) {
        return Err("shape one bounded text row at a time".into());
    }
    if text.is_empty() {
        return Ok(ShapedRun { glyphs: Vec::new(), advance: 0.0 });
    }
    let face = FontRef::new(bytes).map_err(|e| e.to_string())?;
    // Only a vowel or tone mark set on its base (or Sara Am, whose Nikhahit is) needs positioning:
    // digits and bare letters shape the same without it.
    if !legacy_thai && text.chars().any(needs_thai_positioning) && !positions_thai_marks(&face) {
        return Err("the source subset has no Thai mark positioning (GPOS mark/mkmk); select its full font".into());
    }
    if text.chars().any(|c| matches!(u32::from(c), 0x0600..=0x06ff | 0x0750..=0x077f | 0x08a0..=0x0dff | 0x0e80..=0x0fff | 0x1780..=0x17ff))
        && face.gsub().is_err()
    {
        return Err("the source subset has no contextual substitution tables; select its full font".into());
    }
    let data = ShaperData::new(&face);
    let shaper = data.shaper(&face).build();
    let em = f64::from(shaper.units_per_em().max(1));
    let base = if unicode_bidi::get_base_direction(text) == unicode_bidi::Direction::Rtl { Level::rtl() } else { Level::ltr() };
    let bidi = ParagraphBidiInfo::new(text, Some(base));
    let (levels, runs) = bidi.visual_runs(0..text.len());
    let mut glyphs = Vec::new();
    let mut x = 0.0;
    for run in runs {
        let Some(input) = text.get(run.clone()) else { continue };
        let rtl = levels.get(run.start).is_some_and(Level::is_rtl);
        let mut buffer = UnicodeBuffer::new();
        buffer.push_str(input);
        buffer.set_cluster_level(BufferClusterLevel::MonotoneGraphemes);
        buffer.set_direction(if rtl { Direction::RightToLeft } else { Direction::LeftToRight });
        buffer.guess_segment_properties();
        let output = shaper.shape(buffer, ShapeOptions::new());
        let mut starts: Vec<_> = output.glyph_infos().iter().map(|g| g.cluster as usize).collect();
        starts.sort_unstable();
        starts.dedup();
        let mut seen = std::collections::HashSet::new();
        for (g, p) in output.glyph_infos().iter().zip(output.glyph_positions()) {
            if g.glyph_id == 0 {
                let missing = input.get(g.cluster as usize..).and_then(|s| s.chars().next()).unwrap_or('\u{fffd}');
                return Err(format!(
                    "the full font lacks a required contextual glyph for {missing} (U+{:04X}); choose the complete source face",
                    u32::from(missing)
                ));
            }
            let start = g.cluster as usize;
            let end = starts.get(starts.partition_point(|i| *i <= start)).copied().unwrap_or(input.len());
            let logical = if seen.insert(start) { input.get(start..end).unwrap_or_default().to_string() } else { String::new() };
            glyphs.push(ShapedGlyph {
                id: GlyphId::new(g.glyph_id),
                position: [x + f64::from(p.x_offset) / em, f64::from(p.y_offset) / em],
                text: logical,
            });
            x += f64::from(p.x_advance) / em;
        }
    }
    if !x.is_finite() || glyphs.len() > 65_534 {
        return Err("shaped row exceeds its geometry budget".into());
    }
    Ok(ShapedRun { glyphs, advance: x })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where the GPOS table starts in an sfnt.
    fn gpos(bytes: &[u8]) -> usize {
        let count = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
        let record = (0..count).map(|i| 12 + i * 16).find(|&r| &bytes[r..r + 4] == b"GPOS").unwrap();
        u32::from_be_bytes(bytes[record + 8..record + 12].try_into().unwrap()) as usize
    }

    fn u16_at(bytes: &[u8], at: usize) -> usize {
        u16::from_be_bytes([bytes[at], bytes[at + 1]]) as usize
    }

    /// Where the GPOS ScriptList starts.
    fn script_list(bytes: &[u8]) -> usize {
        gpos(bytes) + u16_at(bytes, gpos(bytes) + 4)
    }

    /// Where script `tag`'s table starts.
    fn script(bytes: &[u8], tag: &[u8; 4]) -> usize {
        let list = script_list(bytes);
        let record = (0..u16_at(bytes, list)).map(|i| list + 2 + i * 6).find(|&r| &bytes[r..r + 4] == tag).unwrap();
        list + u16_at(bytes, record + 4)
    }

    /// Retag script `from` as `to`, keeping the records sorted by tag as the shaper's binary
    /// search needs.
    fn retag_script(bytes: &mut [u8], from: &[u8; 4], to: &[u8; 4]) {
        let list = script_list(bytes);
        let count = u16_at(bytes, list);
        let mut records: Vec<[u8; 6]> = (0..count).map(|i| bytes[list + 2 + i * 6..list + 8 + i * 6].try_into().unwrap()).collect();
        records.iter_mut().find(|r| &r[..4] == from).unwrap()[..4].copy_from_slice(to);
        records.sort_by(|a, b| a[..4].cmp(&b[..4]));
        for (i, record) in records.iter().enumerate() {
            bytes[list + 2 + i * 6..list + 8 + i * 6].copy_from_slice(record);
        }
    }

    /// A shaper uses a font's `thai` script when it has one: marks the font registers only for
    /// Latin don't position Thai.
    #[test]
    fn thai_layout_counts_only_the_script_the_shaper_selects() {
        let mut bytes = crate::script::INTER_REGULAR.to_vec();
        // Inter's DFLT becomes a `thai` script whose default language system has no features;
        // its latn script keeps `mark` and `mkmk`.
        retag_script(&mut bytes, b"DFLT", b"thai");
        let thai = script(&bytes, b"thai");
        let language = thai + u16_at(&bytes, thai);
        assert_ne!(language, thai, "a default language system");
        bytes[language + 2..language + 6].copy_from_slice(&[0xFF, 0xFF, 0, 0]);
        assert!(!has_thai_layout(&bytes), "the latn script's marks are not the thai script's");
    }

    /// Given no language, the shaper takes a language system tagged `dflt` before the script's
    /// default one, in both directions.
    #[test]
    fn thai_layout_follows_a_language_system_tagged_dflt() {
        // Without DFLT the shaper falls back to latn, whose default language system has marks and
        // is shared by its CAT, MOL and ROM records. Cyrillic's default one has only `kern`.
        let mut base = crate::script::INTER_REGULAR.to_vec();
        retag_script(&mut base, b"DFLT", b"zzzz");
        assert!(has_thai_layout(&base));
        let latn = script(&base, b"latn");
        let kern_only = script(&base, b"cyrl") + u16_at(&base, script(&base, b"cyrl"));
        let kern_only = u16::try_from(kern_only - latn).unwrap().to_be_bytes();
        let rom = (0..u16_at(&base, latn + 2)).map(|j| latn + 4 + j * 6).find(|&r| &base[r..r + 4] == b"ROM ").unwrap();
        // ROM becomes `dflt` (still sorted last) and has only kerning: it wins over the default.
        let mut named_without = base.clone();
        named_without[rom..rom + 4].copy_from_slice(b"dflt");
        named_without[rom + 4..rom + 6].copy_from_slice(&kern_only);
        assert!(!has_thai_layout(&named_without), "the dflt language system has no marks");
        // The default has only kerning and the `dflt` one keeps the marks: it wins again.
        let mut default_without = base.clone();
        default_without[rom..rom + 4].copy_from_slice(b"dflt");
        default_without[latn..latn + 2].copy_from_slice(&kern_only);
        assert!(has_thai_layout(&default_without), "the dflt language system has the marks");
    }

    /// A GPOS table alone is not mark positioning: with its `mark` and `mkmk` features renamed,
    /// as in a kerning-only subset, a face can't stack Thai vowels and tones.
    #[test]
    fn thai_layout_needs_mark_positioning_features() {
        let inter = crate::script::INTER_REGULAR;
        assert!(has_thai_layout(inter), "Inter positions marks under its default script");
        let mut bytes = inter.to_vec();
        let table = gpos(&bytes);
        let features = table + u16_at(&bytes, table + 6);
        let mut renamed = 0;
        for i in 0..u16_at(&bytes, features) {
            let tag = features + 2 + i * 6;
            if matches!(&bytes[tag..tag + 4], b"mark" | b"mkmk") {
                bytes[tag..tag + 4].copy_from_slice(b"kern");
                renamed += 1;
            }
        }
        assert!(renamed > 0);
        assert!(FontRef::new(&bytes).unwrap().gpos().is_ok(), "the GPOS table still parses");
        assert!(!has_thai_layout(&bytes));
        let error = shape(&bytes, "กิ่").unwrap_err();
        assert!(error.contains("mark positioning"), "{error}");
    }

    #[test]
    fn thai_positioning_does_not_require_optional_gsub() {
        let Some(face) = crate::document_thai_font() else {
            eprintln!("skipping thai_positioning_does_not_require_optional_gsub: built without craft-fonts (set CRAFT_FONTS_DIR to run it)");
            return;
        };
        let mut bytes = face.bytes.to_vec();
        // Keep the actual GPOS anchors and outlines while removing optional substitutions.
        // Table payloads stay at their original offsets; no font fixture is committed.
        let count = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
        let tables: Vec<_> = bytes[12..12 + count * 16].as_chunks::<16>().0.iter().filter(|t| &t[..4] != b"GSUB").map(|t| t.to_vec()).collect();
        bytes[4..6].copy_from_slice(&(tables.len() as u16).to_be_bytes());
        for (i, table) in tables.iter().enumerate() {
            bytes[12 + i * 16..28 + i * 16].copy_from_slice(table);
        }
        assert!(FontRef::new(&bytes).unwrap().gsub().is_err());
        assert!(has_thai_layout(&bytes));
        let shaped = shape(&bytes, "กิ่ น้ำ").unwrap();
        assert!(shaped.advance > 0.0);
        assert!(shaped.glyphs.iter().all(|g| g.position.iter().all(|p| p.is_finite())));
    }

    /// `bytes` without the tables tagged `drop`, as a producer subsets a font for printing
    /// (Chromium and Edge keep no GSUB, GPOS or GDEF). Table payloads stay at their offsets.
    fn without_tables(bytes: &[u8], drop: &[&[u8; 4]]) -> Vec<u8> {
        let mut bytes = bytes.to_vec();
        let count = u16_at(&bytes, 4);
        let tables: Vec<_> =
            bytes[12..12 + count * 16].as_chunks::<16>().0.iter().filter(|t| !drop.iter().any(|d| &t[..4] == *d)).map(|t| t.to_vec()).collect();
        bytes[4..6].copy_from_slice(&(tables.len() as u16).to_be_bytes());
        for (i, table) in tables.iter().enumerate() {
            bytes[12 + i * 16..28 + i * 16].copy_from_slice(table);
        }
        bytes
    }

    /// A Thai face with its layout tables places a tone mark on an upper vowel; the same face
    /// printed without them (#10957) does not, though its cmap still maps every mark. Text
    /// without Thai marks lays out in either.
    #[test]
    fn thai_marks_need_the_faces_own_positioning() {
        let Some(face) = crate::document_thai_font() else {
            eprintln!("skipping thai_marks_need_the_faces_own_positioning: built without craft-fonts (set CRAFT_FONTS_DIR to run it)");
            return;
        };
        let complete = ThaiMarks::of(face.bytes);
        assert!(complete.places("ที่ เพื่อ ก่อน"));
        let printed = ThaiMarks::of(&without_tables(face.bytes, &[b"GSUB", b"GPOS", b"GDEF"]));
        assert!(!printed.places("ที่"), "the mark would be drawn low, over the vowel");
        assert!(!printed.places("ก่อน"));
        assert!(printed.places("กขค 123"), "no marks to place");
    }

    #[test]
    fn sara_am_needs_both_glyphs_and_positioning() {
        let mut face = ThaiMarks { mapped: (1 << 3) | (1 << 2), positioned: true, ..Default::default() };
        assert!(!face.places("กำ"));
        face.mapped |= 1 << 0x1d;
        assert!(face.places("กำ"));
        face.positioned = false;
        assert!(!face.places("กำ"));
        face.pua = 1;
        assert!(!face.places("ปำ"));
        face.pua |= 1 << 0x11;
        assert!(face.places("ปำ"));
    }

    /// A face that positions marks but has no glyph for one, as a subset that drew only a
    /// substituted form of a tone mark, can't place it: a shaper draws nothing for it.
    #[test]
    fn a_thai_mark_without_a_glyph_is_not_placed() {
        let inter = ThaiMarks::of(crate::script::INTER_REGULAR);
        assert!(!inter.has_thai);
        assert!(has_thai_layout(crate::script::INTER_REGULAR), "Inter positions marks under its default script");
        assert!(!inter.places("ที่"));
        assert!(inter.places("Hello"));
        assert!(!ThaiMarks::of(b"not a font").places("ที่"));
    }
}
