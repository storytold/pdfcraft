//! What content editing and redaction need from a PDF font: how to split a string into character
//! codes, each code's advance width, the glyph height (ascent, descent), and what each code means
//! (Unicode) — and back, which text the font can show. Widths come from the font dictionary
//! (`/Widths`, `/W`, `/DW`, `/MissingWidth`); a simple font with no `/Widths` uses its embedded
//! sfnt program's advances, else the exact published standard-14 metrics ([`crate::Std14`]).
//!
//! Meanings come from `/ToUnicode`, else the encoding (`/Encoding` base and `/Differences` glyph
//! names, ISO 32000-2 Annex D). A code may deliberately have **no** meaning: where the font's own
//! built-in encoding governs and we hold no table for it — Symbol, ZapfDingbats, MacExpert — this
//! module reports nothing rather than the Latin letter at that code. Callers must treat a missing
//! meaning as "unknown", never as "absent": `redact` matches on this map, and a wrong character
//! there is worse than no character.

use craft_pdf::fonts::indic_clusters::{self, IndicClusters};
use std::borrow::Cow;
use std::collections::{BinaryHeap, HashMap, HashSet};

use pdfcraft_cos::{DecodeBudget, Dict, Document, Object, Stream};

/// How the bytes of a string map to codes.
#[derive(Clone, Debug, PartialEq)]
enum Codes {
    One,
    Two,
    /// Codespace ranges `(length, low, high)` from an embedded CMap.
    Ranges(Vec<(usize, Vec<u8>, Vec<u8>)>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Metrics {
    codes: Codes,
    /// Simple fonts: `/FirstChar` and `/Widths`.
    first: u32,
    widths: Vec<f64>,
    /// Composite fonts: CID → width, and CID ranges with one width.
    cid_widths: HashMap<u32, f64>,
    cid_ranges: Spans<f64>,
    /// Code → CID for embedded non-identity CMaps (`cidrange` / `cidchar`).
    cid_map: Spans<u32>,
    default: f64,
    /// Composite fonts with an explicit `/DW`: `/W` may leave out the glyphs that have that
    /// width (Chrome and Skia do), so a CID missing from `/W` is not a missing glyph.
    explicit_default: bool,
    /// The standard-14 face to measure with when the dictionary carries no `/Widths`.
    std14: Option<crate::Std14>,
    /// [`Metrics::std14`] is the face `/BaseFont` names (or a common alias of it), not a guess.
    std14_named: bool,
    /// Glyph units → text space (0.001, or `/FontMatrix[0]` for Type 3).
    pub scale: f64,
    /// Glyph box in text space per unit of font size.
    pub ascent: f64,
    pub descent: f64,
    pub composite: bool,
    /// Type 3 glyphs use their own drawing procedures and cannot form a text clip.
    pub type3: bool,
    /// Code → Unicode text.
    unicode: Unicode,
    /// `/BaseFont` (or Type 3 descriptor's `/FontName`), and whether it is a subset (`ABCDEF+Name`: other glyphs are missing).
    pub base_font: String,
    pub subset: bool,
    /// Whether the PDF identifies this face as bold or italic. These come from the
    /// font name and, when present, `/FontDescriptor` flags/weight/angle.
    pub bold: bool,
    pub italic: bool,
    /// Italic from the font name or a non-zero `/ItalicAngle` only: the descriptor's Italic flag
    /// alone doesn't count, since exporters set it on upright faces.
    pub slanted: bool,
    /// Whether this font draws Indic text in visual order (pre-base vowel signs before their
    /// consonant): a known legacy Indic font whose Unicode mapping is Indic. See [`legacy_indic_font`].
    pub visual_order: bool,
    /// Bytes per code for writing new text (1 for simple fonts, else the codespace length).
    code_len: usize,
    /// Valid single-character explicit mappings, preindexed once for large full CJK fonts.
    explicit_reverse: HashMap<char, u32>,
    /// Glyphs a shaping producer drew for an Indic consonant cluster (a conjunct such as क्ष, a
    /// half form such as क्, a reph र्), by the text the ToUnicode gives them, longest first. See
    /// [`IndicClusters`].
    /// Built on the first [`Metrics::encode`], so reading text pays nothing for it.
    cluster_reverse: Clusters,
    /// Subset CIDFontType2 only: one bit per CID (below 65 536) whose glyph has an outline in the
    /// embedded program. See [`cids_with_outlines`].
    outlined_cids: Vec<u64>,
    /// Subset simple font with an sfnt program only: one bit per code (0–255) whose glyph the
    /// program has. See [`codes_with_glyphs`].
    glyph_codes: Option<[u64; 4]>,
    /// Whether this font is an OCR placeholder font with no real letterforms (e.g. `/Glyphless`).
    glyphless: bool,
    /// A stream these metrics come from (a CMap, the program, `/CIDToGIDMap`, a Type 3 glyph
    /// description) was left unread because the decode allowance [`Metrics::from_dict_within`]
    /// was given was spent: what it would have decided (code lengths, CIDs, widths, meanings, a
    /// Type 3 font's height) is a guess. It is set exactly when the allowance counted a refusal
    /// during the read ([`DecodeBudget::refused`]), which callers that share it may refuse on; a
    /// read that fails without one, such as an empty stream behind a filter nothing decodes,
    /// doesn't set it, with or without anything left.
    pub past_allowance: bool,
    /// A codespace range of the embedded CMap was dropped (not one to four bytes, or past the range
    /// limit): how the font's codes split into characters is then a guess, and a caller that must
    /// know which text a string holds (redaction) refuses to rely on it.
    pub codespaces_dropped: bool,
}

fn nums(doc: &Document, o: Option<&Object>) -> Vec<f64> {
    o.map(|o| doc.resolve(o))
        .and_then(|a| a.as_array().map(|a| a.iter().map(|x| doc.resolve(x).as_f64().unwrap_or(0.0)).collect()))
        .unwrap_or_default()
}

fn dict(doc: &Document, o: Option<&Object>) -> Option<Dict> {
    o.and_then(|o| doc.resolve(o).as_dict().cloned())
}

/// Strip a six-letter uppercase `ABCDEF+` subset prefix, if present.
fn strip_subset_prefix(name: &str) -> &str {
    name.split_once('+').filter(|(tag, _)| tag.len() == 6 && tag.bytes().all(|b| b.is_ascii_uppercase())).map_or(name, |(_, rest)| rest)
}

/// Whether `name` identifies an OCR placeholder font that carries widths and Unicode mappings
/// for invisible (`3 Tr`) text selection but no real letterforms.
fn glyphless_font_name(name: &str) -> bool {
    let stem = strip_subset_prefix(name).to_ascii_lowercase();
    stem.starts_with("glyphless") || stem.starts_with("hiddenhorzocr") || stem.starts_with("hiddenvertocr")
}

/// Whether `font` carries a known OCR placeholder font name (`Glyphless*`, `HiddenHorzOCR`,
/// `HiddenVertOCR`, with optional six-letter `ABCDEF+` subset prefix).
fn has_glyphless_font_name(doc: &Document, font: &Dict) -> bool {
    let descendant = dict(doc, font.get(b"DescendantFonts").and_then(|o| doc.resolve(o).as_array().and_then(|a| a.first()).cloned()).as_ref());
    let descriptor = dict(doc, descendant.as_ref().unwrap_or(font).get(b"FontDescriptor"));
    [font.name(b"BaseFont"), descendant.as_ref().and_then(|d| d.name(b"BaseFont")), descriptor.as_ref().and_then(|d| d.name(b"FontName"))]
        .into_iter()
        .flatten()
        .any(|name| glyphless_font_name(&String::from_utf8_lossy(name)))
}

/// If every non-zero `/CIDToGIDMap` entry (skipping CID 0) maps to the exact same glyph ID and
/// there are at least 64 such entries, returns that shared glyph ID.
fn shared_single_gid(map: &[u8]) -> Option<usize> {
    let mut gids = map.as_chunks::<2>().0.iter().skip(1).map(|gid| usize::from(u16::from_be_bytes(*gid))).filter(|&gid| gid != 0);
    let mapped_gid = gids.next()?;
    let mut mapped = 1usize;
    for gid in gids {
        if gid != mapped_gid {
            return None;
        }
        mapped += 1;
    }
    (mapped >= 64).then_some(mapped_gid)
}

/// Returns `Some(gid)` when `loca` has exactly one outlined glyph ID (`>= 1`), stopping at the
/// second outlined glyph.
fn only_outlined_gid_from_loca(loca: &skrifa::raw::tables::loca::Loca<'_>) -> Option<usize> {
    let mut outlined =
        (1..loca.len().min(0x1_0000)).filter(|&gid| loca.get_raw(gid).zip(loca.get_raw(gid + 1)).is_some_and(|(start, end)| end > start));
    let gid = outlined.next()?;
    outlined.next().is_none().then_some(gid)
}

/// Returns `Some(gid)` when the TrueType program in `face` has exactly one outlined glyph ID.
fn only_outlined_gid(face: &skrifa::FontRef<'_>) -> Option<usize> {
    use skrifa::raw::TableProvider as _;
    let loca = face.loca(None).ok()?;
    only_outlined_gid_from_loca(&loca)
}

/// Whether `descendant`'s `/CIDToGIDMap` stream maps at least 64 CIDs solely to `mapped_gid`.
/// Returns `None` if decoding failed or spent the allowance.
fn stream_shares_single_gid(doc: &Document, descendant: Option<&Dict>, mapped_gid: usize, budget: &mut DecodeBudget) -> Option<bool> {
    let cid_to_gid = descendant.and_then(|d| d.get(b"CIDToGIDMap")).map(|o| doc.resolve(o));
    let Some(Object::Stream(map)) = cid_to_gid.as_deref() else { return Some(false) };
    let mut reads = Reads::new(doc, budget);
    let Some(map) = reads.decode(map, MAX_CID_TO_GID) else {
        return (!reads.refused).then_some(false);
    };
    Some(shared_single_gid(&map) == Some(mapped_gid))
}

#[cfg(test)]
fn is_glyphless(doc: &Document, font: &Dict) -> bool {
    let mut budget = DecodeBudget::new(usize::MAX, 0);
    let mut reads = Reads::new(doc, &mut budget);
    has_glyphless_font_name(doc, font) || composite_outlines_and_glyphless(doc, font, false, None, &mut reads).1
}

/// Whether `font`'s `/Encoding` is the name Identity-H, given directly or through a reference,
/// as [`Metrics::from_dict`] reads it (a Type 0 font's `/Encoding` may be indirect).
fn identity_h(doc: &Document, font: &Dict) -> bool {
    font.get(b"Encoding").is_some_and(|e| doc.resolve(e).as_name() == Some(b"Identity-H".as_slice()))
}

/// Whether `base_font` (subset tag allowed) names a legacy Indic font family that is laid out in
/// visual order (Kruti Dev, DevLys, Chanakya, Shusha, Shivaji, Walkman, Akruti, APS-DV, DV-TT…).
fn legacy_indic_font(base_font: &str) -> bool {
    let name = strip_subset_prefix(base_font).to_ascii_lowercase();
    ["kruti", "devlys", "chanakya", "shusha", "shivaji", "walkman", "akruti"].iter().any(|n| name.contains(n))
        || ["aps-", "dv-"].iter().any(|p| name.starts_with(p))
}

/// A source PDF's sfnt program for an in-memory editor. Never a bundled font or an export
/// fallback. Type 1/Type 3 programs cannot be consumed by an sfnt text renderer.
pub fn embedded_sfnt(doc: &Document, font: &Dict) -> Option<Vec<u8>> {
    // No total: one font's two programs, and the metrics read that may adapt one, are each
    // bounded by that stream's own limit.
    embedded_sfnt_within(doc, font, &mut DecodeBudget::new(usize::MAX, 0))
}

/// The largest embedded sfnt program read for the editor.
const MAX_SFNT: usize = 16 << 20;

/// [`embedded_sfnt`], decoding against `budget`, which an enumeration of a page's fonts shares:
/// each program decoded is charged whether or not it turns out to be usable, and so are the
/// streams of the metrics read that adapts a program without a Unicode cmap.
pub fn embedded_sfnt_within(doc: &Document, font: &Dict, budget: &mut DecodeBudget) -> Option<Vec<u8>> {
    use skrifa::{MetadataProvider as _, raw::TableProvider as _};
    if has_glyphless_font_name(doc, font) {
        return None;
    }
    let descendant = dict(doc, font.get(b"DescendantFonts").and_then(|o| doc.resolve(o).as_array().and_then(|a| a.first()).cloned()).as_ref());
    let descriptor = dict(doc, descendant.as_ref().unwrap_or(font).get(b"FontDescriptor"))?;
    for key in [b"FontFile2".as_slice(), b"FontFile3".as_slice()] {
        let Some(object) = descriptor.get(key) else { continue };
        let object = doc.resolve(object);
        let Object::Stream(stream) = object.as_ref() else { continue };
        // As in `Reads::decode`: each stage within the limit, the program, the last, too, read
        // through a view of the stream; once the allowance is spent a program with data is refused
        // before its parameters are resolved.
        let Ok(mut bytes) = budget.decode_stages_within(doc, stream, MAX_SFNT) else { continue };
        let Ok(face) = skrifa::FontRef::from_index(&bytes, 0) else { continue };
        if face.metrics(skrifa::instance::Size::unscaled(), skrifa::instance::LocationRef::default()).units_per_em == 0 {
            continue;
        }
        let own_cmap = face.charmap().mappings().next().is_some();
        let single_gid = only_outlined_gid(&face);
        // A legacy THSarabunPSK subset may keep a Latin-only cmap beside its Thai glyphs, which
        // only the PDF's verified maps reach (`composite_glyph_maps`); other programs keep theirs.
        let base_font = font.name(b"BaseFont").map(String::from_utf8_lossy).unwrap_or_default();
        if own_cmap && !base_font.rsplit('+').next().is_some_and(|f| f.starts_with("THSarabunPSK")) {
            if let Some(gid) = single_gid
                && stream_shares_single_gid(doc, descendant.as_ref(), gid, budget) != Some(false)
            {
                continue;
            }
            return Some(bytes);
        }
        // A composite font's cmap is rebuilt only through Identity-H codes (`composite_glyph_maps`):
        // with any other `/Encoding` nothing is, so its metrics aren't read, and a program with a
        // cmap of its own is kept as it is, as when the rebuild finds nothing.
        if font.name(b"Subtype") == Some(b"Type0") && !identity_h(doc, font) {
            if own_cmap {
                if let Some(gid) = single_gid
                    && stream_shares_single_gid(doc, descendant.as_ref(), gid, budget) != Some(false)
                {
                    continue;
                }
                return Some(bytes);
            }
            continue;
        }
        // PDF subsets may remove the Unicode cmap entirely. Rebuild an editor-only
        // cmap from ToUnicode and the actual CID-to-glyph map; source bytes stay unchanged.
        // Metrics read past the allowance, its widths' read of the program again included,
        // adapt no copy. Skip redundant structural glyphless check when >=2 (or 0) outlined glyphs exist.
        let known_glyphless = single_gid.is_none().then_some(false);
        let metrics = Metrics::from_dict_with_glyphless(doc, font, budget, known_glyphless);
        if metrics.glyphless || metrics.past_allowance {
            continue;
        }
        let mut mappings = std::collections::BTreeMap::new();
        if metrics.composite {
            let refused = budget.refused();
            if let Some((map, _)) = composite_glyph_maps(doc, font, &bytes, &metrics, budget) {
                mappings = map;
            } else if budget.refused() > refused {
                // The map the cmap is rebuilt from was left unread for want of the allowance: no
                // copy is listed, adapted or as it is, as for metrics read past it.
                continue;
            }
            if own_cmap {
                let charmap = face.charmap();
                if mappings.keys().all(|&u| char::from_u32(u).is_some_and(|c| charmap.map(c).is_some())) {
                    return Some(bytes);
                }
                // The program's own mappings stay; the PDF's fill only what they lack.
                mappings.extend(charmap.mappings().filter(|(_, g)| g.to_u32() != 0).take(65_537).map(|(u, g)| (u, g.to_u32())));
                let mut merged = bytes.clone();
                let usable = append_editor_cmap(&mut merged, &mappings).is_some()
                    && skrifa::FontRef::new(&merged).is_ok_and(|font| font.charmap().mappings().next().is_some());
                return Some(if usable { merged } else { bytes });
            }
        } else if own_cmap {
            return Some(bytes);
        } else if let Ok(cmap) = face.cmap() {
            let remap_mac = descriptor_flags(doc, &descriptor) & 32 != 0 && has_mac_roman(&cmap);
            let charmap = face.charmap();
            for code in 0..=255 {
                let Some(text) = metrics.unicode.text(code) else { continue };
                let Some(ch) = only_char(&text) else { continue };
                // ToUnicode names the editor key. The PDF encoding, not the extracted text,
                // selects the outline, even when the two describe different characters.
                let glyph = if remap_mac {
                    simple_glyph(&charmap, Some(&cmap), &metrics.unicode, code, true)
                } else {
                    cmap.map_codepoint(code).or_else(|| cmap.map_codepoint(code + 0xf000))
                };
                let Some(glyph) = glyph else { continue };
                let glyph = glyph.to_u32();
                if glyph > 0 {
                    mappings.entry(u32::from(ch)).or_insert(glyph);
                }
            }
        }
        if !mappings.is_empty()
            && append_editor_cmap(&mut bytes, &mappings).is_some()
            && skrifa::FontRef::new(&bytes).is_ok_and(|font| font.charmap().mappings().next().is_some())
        {
            return Some(bytes);
        }
    }
    None
}

/// The CIDs (below 65 536) of a subset Type 0 font over an embedded TrueType program whose glyph
/// has outline data, plus whether the font is a shared-glyph placeholder font. Decodes
/// `FontFile2` and `/CIDToGIDMap` at most once each against `reads`.
fn composite_outlines_and_glyphless(
    doc: &Document,
    font: &Dict,
    is_subset: bool,
    known_glyphless: Option<bool>,
    reads: &mut Reads<'_>,
) -> (Vec<u64>, bool) {
    use skrifa::raw::TableProvider as _;
    if known_glyphless == Some(true) {
        return (Vec::new(), true);
    }
    let Some(descendant) = dict(doc, font.get(b"DescendantFonts").and_then(|o| doc.resolve(o).as_array().and_then(|a| a.first()).cloned()).as_ref())
    else {
        return (Vec::new(), false);
    };
    let font_file2 = |doc: &Document, reads: &mut Reads<'_>| {
        let program = dict(doc, descendant.get(b"FontDescriptor")).and_then(|d| d.get(b"FontFile2").cloned())?;
        let program = doc.resolve(&program);
        let Object::Stream(stream) = program.as_ref() else { return None };
        reads.decode(stream, MAX_SFNT)
    };
    if !is_subset {
        if known_glyphless == Some(false) {
            return (Vec::new(), false);
        }
        let cid_to_gid = descendant.get(b"CIDToGIDMap").map(|o| doc.resolve(o));
        let Some(Object::Stream(map)) = cid_to_gid.as_deref() else { return (Vec::new(), false) };
        let Some(map) = reads.decode(map, MAX_CID_TO_GID) else { return (Vec::new(), false) };
        let Some(mapped_gid) = shared_single_gid(&map) else { return (Vec::new(), false) };
        let Some(bytes) = font_file2(doc, reads) else { return (Vec::new(), false) };
        let glyphless = skrifa::FontRef::from_index(&bytes, 0).ok().and_then(|face| only_outlined_gid(&face)) == Some(mapped_gid);
        return (Vec::new(), glyphless);
    }
    let Some(bytes) = font_file2(doc, reads) else { return (Vec::new(), false) };
    let Some(loca) = skrifa::FontRef::from_index(&bytes, 0).ok().and_then(|face| face.loca(None).ok()) else { return (Vec::new(), false) };
    let outlined = |gid: u32| loca.get_raw(gid as usize).zip(loca.get_raw(gid as usize + 1)).is_some_and(|(start, end)| end > start);
    match descendant.get(b"CIDToGIDMap").map(|o| doc.resolve(o)).as_deref() {
        None | Some(Object::Name(_)) => (bit_set_below_64k((0..loca.len().min(0x1_0000) as u32).filter(|&gid| outlined(gid))), false),
        Some(Object::Stream(map)) => {
            let Some(map) = reads.decode(map, MAX_CID_TO_GID) else { return (Vec::new(), false) };
            if known_glyphless.is_none()
                && let Some(single_gid) = only_outlined_gid_from_loca(&loca)
                && shared_single_gid(&map) == Some(single_gid)
            {
                return (Vec::new(), true);
            }
            let cids = bit_set_below_64k(
                map.as_chunks::<2>()
                    .0
                    .iter()
                    .enumerate()
                    .filter(|(_, gid)| outlined(u32::from(u16::from_be_bytes(**gid))))
                    .map(|(cid, _)| cid as u32),
            );
            (cids, false)
        }
        Some(_) => (Vec::new(), false),
    }
}

/// A simple font with no `/Widths` is drawn (and found by text search) with its embedded
/// program's own advances, so measure with them too; a standard-14 guess from the name can be
/// wider and leave the end of a line outside a redaction mark (#2130). The glyph is the one
/// [`simple_glyph`] finds, else `.notdef`. Only sfnt programs are read; others keep the guess.
fn embedded_widths(doc: &Document, font: &Dict, m: &mut Metrics, reads: &mut Reads<'_>) {
    use skrifa::instance::{LocationRef, Size};
    use skrifa::{GlyphId, MetadataProvider as _, raw::TableProvider as _};
    let Some(descriptor) = dict(doc, font.get(b"FontDescriptor")) else { return };
    let nonsymbolic = descriptor_flags(doc, &descriptor) & 32 != 0;
    for key in [b"FontFile2".as_slice(), b"FontFile3".as_slice()] {
        let Some(object) = descriptor.get(key) else { continue };
        let object = doc.resolve(object);
        let Object::Stream(stream) = object.as_ref() else { continue };
        let Some(bytes) = reads.decode(stream, MAX_SFNT) else { continue };
        let Ok(face) = skrifa::FontRef::from_index(&bytes, 0) else { continue };
        let upem = f64::from(face.metrics(Size::unscaled(), LocationRef::default()).units_per_em);
        if upem == 0.0 {
            continue;
        }
        let advances = face.glyph_metrics(Size::unscaled(), LocationRef::default());
        let (charmap, cmap) = (face.charmap(), face.cmap().ok());
        let remap_mac = nonsymbolic && cmap.as_ref().is_some_and(has_mac_roman);
        m.widths = (0..=255u32)
            .map(|code| {
                let glyph = simple_glyph(&charmap, cmap.as_ref(), &m.unicode, code, remap_mac);
                // A subset holds only the glyphs it draws: 0 keeps `has_glyph` false for the rest.
                match glyph {
                    None if m.subset => 0.0,
                    _ => advances.advance_width(glyph.unwrap_or(GlyphId::NOTDEF)).map_or(0.0, |w| f64::from(w) * 1000.0 / upem),
                }
            })
            .collect();
        m.first = 0;
        return;
    }
}

/// What a glyph draws, from the font's embedded program ([`GlyphInk::ink`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ink {
    /// The box its outline's points span (control points included, so it holds every curve), in
    /// text space per unit of font size: `[x0, y0, x1, y1]` from the glyph origin.
    Box([f64; 4]),
    /// The glyph is in the program and draws nothing (a space).
    Blank,
    /// Not known: no readable program, or the code maps to no glyph in it.
    Unknown,
}

/// Glyph outlines from a font's embedded sfnt program (`FontFile2`, or an OpenType `FontFile3`),
/// so a caller can tell what a glyph draws rather than estimate it from the font's metrics.
/// Simple fonts map codes to glyphs with [`simple_glyph`]; Type 0 fonts over a TrueType program go
/// through `/CIDToGIDMap`. Bare CFF, Type 1 and Type 3 programs aren't read, nor is a glyphless
/// OCR font's, whose one shape stands for every character: their glyphs are [`Ink::Unknown`].
#[derive(Clone, Debug)]
pub struct GlyphInk {
    program: Vec<u8>,
    upem: f64,
    glyphs: Glyphs,
}

#[derive(Clone, Debug)]
enum Glyphs {
    /// Simple font: the glyph for each code (0: none).
    Simple(Vec<u32>),
    /// Type 0: CID = glyph id.
    Identity,
    /// Type 0: the glyph id for each CID, from a `/CIDToGIDMap` stream.
    Map(Vec<u16>),
}

impl GlyphInk {
    /// The ink reader for `font` (a font dictionary whose [`Metrics`] are `metrics`), or `None`
    /// when it has no program this can read. Its program and `/CIDToGIDMap` are decoded from
    /// `budget`, so a page that names many large fonts can't multiply the work.
    pub fn from_dict(doc: &Document, font: &Dict, metrics: &Metrics, budget: &mut DecodeBudget) -> Option<Self> {
        use skrifa::instance::{LocationRef, Size};
        use skrifa::{GlyphId, MetadataProvider as _, raw::TableProvider as _};
        if metrics.type3 || metrics.glyphless {
            return None;
        }
        let descendant = dict(doc, font.get(b"DescendantFonts").and_then(|o| doc.resolve(o).as_array().and_then(|a| a.first()).cloned()).as_ref());
        let descriptor = dict(doc, descendant.as_ref().unwrap_or(font).get(b"FontDescriptor"))?;
        // A composite font's glyphs are only mapped through /CIDToGIDMap, which applies to TrueType.
        let keys: &[&[u8]] = if metrics.composite { &[b"FontFile2"] } else { &[b"FontFile2", b"FontFile3"] };
        for key in keys {
            let Some(object) = descriptor.get(key) else { continue };
            let object = doc.resolve(object);
            let Object::Stream(stream) = object.as_ref() else { continue };
            let Ok(program) = budget.decode_within(stream, MAX_SFNT) else { continue };
            let Ok(face) = skrifa::FontRef::from_index(&program, 0) else { continue };
            let upem = f64::from(face.metrics(Size::unscaled(), LocationRef::default()).units_per_em);
            if upem == 0.0 {
                continue;
            }
            let glyphs = if metrics.composite {
                match descendant.as_ref()?.get(b"CIDToGIDMap").map(|o| doc.resolve(o)).as_deref() {
                    None | Some(Object::Name(_)) => Glyphs::Identity,
                    Some(Object::Stream(map)) => {
                        Glyphs::Map(budget.decode_within(map, 1 << 17).ok()?.as_chunks::<2>().0.iter().map(|g| u16::from_be_bytes(*g)).collect())
                    }
                    Some(_) => return None,
                }
            } else {
                let (charmap, cmap) = (face.charmap(), face.cmap().ok());
                let remap_mac = descriptor_flags(doc, &descriptor) & 32 != 0 && cmap.as_ref().is_some_and(has_mac_roman);
                Glyphs::Simple(
                    (0..=255u32)
                        .map(|code| simple_glyph(&charmap, cmap.as_ref(), &metrics.unicode, code, remap_mac).map_or(0, GlyphId::to_u32))
                        .collect(),
                )
            };
            return Some(Self { program, upem, glyphs });
        }
        None
    }

    /// What the glyph for `code` draws. `metrics` are the font's (for its code → CID mapping).
    pub fn ink(&self, metrics: &Metrics, code: u32) -> Ink {
        use skrifa::instance::{LocationRef, Size};
        use skrifa::outline::DrawSettings;
        use skrifa::{GlyphId, MetadataProvider as _};
        let glyph = match &self.glyphs {
            Glyphs::Simple(table) => table.get(code as usize).copied().unwrap_or(0),
            Glyphs::Identity => metrics.cid(code),
            Glyphs::Map(map) => map.get(metrics.cid(code) as usize).map_or(0, |g| u32::from(*g)),
        };
        if glyph == 0 {
            return Ink::Unknown;
        }
        // ponytail: the program is parsed again for each glyph measured; keep the parsed
        // outlines if redacting text-heavy pages gets slow.
        let Ok(face) = skrifa::FontRef::from_index(&self.program, 0) else { return Ink::Unknown };
        let Some(outline) = face.outline_glyphs().get(GlyphId::new(glyph)) else { return Ink::Unknown };
        let mut pen = BoundsPen(None);
        if outline.draw(DrawSettings::unhinted(Size::unscaled(), LocationRef::default()), &mut pen).is_err() {
            return Ink::Unknown;
        }
        match pen.0 {
            None => Ink::Blank,
            Some([x0, y0, x1, y1]) => {
                let s = 1.0 / self.upem;
                Ink::Box([f64::from(x0) * s, f64::from(y0) * s, f64::from(x1) * s, f64::from(y1) * s])
            }
        }
    }
}

/// The box an outline's points span, on and off the curve.
struct BoundsPen(Option<[f32; 4]>);

impl BoundsPen {
    fn add(&mut self, x: f32, y: f32) {
        if !(x.is_finite() && y.is_finite()) {
            return;
        }
        self.0 = Some(match self.0 {
            None => [x, y, x, y],
            Some([x0, y0, x1, y1]) => [x0.min(x), y0.min(y), x1.max(x), y1.max(y)],
        });
    }
}

impl skrifa::outline::OutlinePen for BoundsPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.add(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.add(x, y);
    }
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.add(cx0, cy0);
        self.add(x, y);
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.add(cx0, cy0);
        self.add(cx1, cy1);
        self.add(x, y);
    }
    fn close(&mut self) {}
}

/// Whether `cmap` has a Macintosh Roman (1, 0) subtable to look a glyph up in. A record whose
/// subtable cannot be read, or has a format `map_codepoint` does not read, counts as absent.
fn has_mac_roman(cmap: &skrifa::raw::tables::cmap::Cmap) -> bool {
    use skrifa::raw::tables::cmap::{CmapSubtable as Table, PlatformId};
    cmap.encoding_records().iter().any(|record| {
        record.platform_id() == PlatformId::Macintosh
            && record.encoding_id() == 0
            && record.subtable(cmap.offset_data()).is_ok_and(|table| {
                matches!(
                    table,
                    Table::Format0(_) | Table::Format4(_) | Table::Format6(_) | Table::Format10(_) | Table::Format12(_) | Table::Format13(_)
                )
            })
    })
}

/// Prefer the encoding's character in the Unicode cmap. In a non-symbolic font, the
/// Macintosh Roman subtable takes the character's Mac Roman code, not the PDF byte:
/// WinAnsi 0xE9 (é) is Mac Roman 0x8E, whereas Mac Roman 0xE9 is È.
/// `code` itself, also at 0xF000, 0xF100 and 0xF200, is tried last: only in a Windows
/// Symbol (3, 0) table after a Mac Roman lookup, else in any table.
fn simple_glyph(
    charmap: &skrifa::charmap::Charmap,
    cmap: Option<&skrifa::raw::tables::cmap::Cmap>,
    unicode: &Unicode,
    code: u32,
    remap_mac: bool,
) -> Option<skrifa::GlyphId> {
    let found = |g: Option<skrifa::GlyphId>| g.filter(|g| *g != skrifa::GlyphId::NOTDEF);
    // WinAnsi 0xA0 and MacRoman 0xCA read as spaces (ISO 32000-1 Annex D.2), but the renderer
    // looks up `nbspace` in both cmaps. A `/Differences` entry names its own glyph.
    let character = match unicode.encoding.get(&code).and_then(|t| only_char(t)) {
        Some(' ') if remap_mac && matches!(code, 0xA0 | 0xCA) && !unicode.differences.contains(&code) => Some('\u{a0}'),
        other => other,
    };
    if let Some(glyph) = found(character.and_then(|c| charmap.map(c))) {
        return Some(glyph);
    }
    let cmap = cmap?;
    let offsets = [0, 0xF000, 0xF100, 0xF200];
    if remap_mac && let Some(c) = character {
        return mac_roman_glyph(cmap, c).or_else(|| offsets.into_iter().find_map(|o| raw_glyph_in_symbol_table(cmap, code + o)));
    }
    offsets.into_iter().find_map(|o| found(cmap.map_codepoint(code + o)))
}

/// `code` in the cmap's Windows Symbol (3, 0) table. ISO 32000-1 9.6.6.4 looks a string's bytes up
/// only there and in the (1, 0) table, whose codes are Mac Roman in a non-symbolic font. The other
/// tables hold Unicode values or other character sets, where 0x41 is A whatever the encoding says.
fn raw_glyph_in_symbol_table(cmap: &skrifa::raw::tables::cmap::Cmap, code: u32) -> Option<skrifa::GlyphId> {
    use skrifa::raw::tables::cmap::PlatformId;
    cmap.encoding_records().iter().find_map(|record| {
        if record.platform_id() != PlatformId::Windows || record.encoding_id() != 0 {
            return None;
        }
        record.subtable(cmap.offset_data()).ok()?.map_codepoint(code).filter(|g| *g != skrifa::GlyphId::NOTDEF)
    })
}

/// `c`'s glyph in the cmap's Macintosh Roman (1, 0) subtable, at the code the repository's Mac
/// Roman table gives it, or at 0xCA for the nonbreaking space, which that table reads as a space.
/// Other non-Unicode subtables are not Mac Roman.
fn mac_roman_glyph(cmap: &skrifa::raw::tables::cmap::Cmap, c: char) -> Option<skrifa::GlyphId> {
    use skrifa::raw::tables::cmap::PlatformId;
    let code = if c == '\u{a0}' { 0xCA } else { crate::encodings::MAC_ROMAN.iter().position(|&u| u == u32::from(c))? };
    let code = u32::try_from(code).ok()?;
    cmap.encoding_records().iter().find_map(|record| {
        if record.platform_id() != PlatformId::Macintosh || record.encoding_id() != 0 {
            return None;
        }
        record.subtable(cmap.offset_data()).ok()?.map_codepoint(code).filter(|g| *g != skrifa::GlyphId::NOTDEF)
    })
}

/// The codes (0–255) of a subset simple font whose glyph its embedded sfnt program has: found
/// by [`simple_glyph`] and, in a TrueType program, with an outline, unless the code shows white
/// space. A subsetter drops the other glyphs, or leaves them empty, while the font's `/Widths`
/// may still give every code a width. `None` without a readable sfnt program.
fn codes_with_glyphs(doc: &Document, font: &Dict, unicode: &Unicode, reads: &mut Reads<'_>) -> Option<[u64; 4]> {
    use skrifa::{MetadataProvider as _, raw::TableProvider as _};
    let descriptor = dict(doc, font.get(b"FontDescriptor"))?;
    let nonsymbolic = descriptor_flags(doc, &descriptor) & 32 != 0;
    for key in [b"FontFile2".as_slice(), b"FontFile3".as_slice()] {
        let Some(object) = descriptor.get(key) else { continue };
        let object = doc.resolve(object);
        let Object::Stream(stream) = object.as_ref() else { continue };
        let Some(bytes) = reads.decode(stream, MAX_SFNT) else { continue };
        let Ok(face) = skrifa::FontRef::from_index(&bytes, 0) else { continue };
        let (charmap, cmap, loca) = (face.charmap(), face.cmap().ok(), face.loca(None).ok());
        let remap_mac = nonsymbolic && cmap.as_ref().is_some_and(has_mac_roman);
        let outlined = |gid: skrifa::GlyphId| {
            let gid = gid.to_u32() as usize;
            loca.as_ref().is_none_or(|loca| loca.get_raw(gid).zip(loca.get_raw(gid + 1)).is_some_and(|(start, end)| end > start))
        };
        let mut bits = [0u64; 4];
        let mut resolved = false;
        for code in 0..=255u32 {
            let Some(gid) = simple_glyph(&charmap, cmap.as_ref(), unicode, code, remap_mac) else { continue };
            resolved = true;
            let blank = unicode.encoding.get(&code).and_then(|t| only_char(t)).is_some_and(char::is_whitespace);
            if (blank || outlined(gid))
                && let Some(word) = bits.get_mut(code as usize / 64)
            {
                *word |= 1u64 << (code % 64);
            }
        }
        // No usable cmap, or no code resolves in it: the renderer may still find the glyphs
        // another way (`post` names, code as glyph id), so the program says nothing about them.
        // A non-symbolic font's Mac Roman table counts even when no character resolves in it:
        // the subset is taken to have none of the glyphs, and an edit sets new text in another font.
        if !resolved && !remap_mac {
            continue;
        }
        return Some(bits);
    }
    None
}

/// Add or replace an editor-only cmap with a bounded Unicode format-12 table.
/// Checked ranges prevent damaged sfnt offsets from indexing outside the source program.
fn append_editor_cmap(bytes: &mut Vec<u8>, mappings: &std::collections::BTreeMap<u32, u32>) -> Option<()> {
    if mappings.len() > 65536 {
        return None;
    }
    let count = u16::from_be_bytes(bytes.get(4..6)?.try_into().ok()?) as usize;
    if count == 0 || count > 256 {
        return None;
    }
    let mut entry = None;
    let mut head = None;
    for i in 0..count {
        let at = 12 + i * 16;
        let record = bytes.get(at..at + 16)?;
        if record.get(..4)? == b"cmap" {
            entry = Some(at);
        }
        if record.get(..4)? == b"head" {
            head = Some(u32::from_be_bytes(record.get(8..12)?.try_into().ok()?) as usize);
        }
    }
    let (entry, head) = match entry {
        Some(entry) => (entry, head),
        None => insert_editor_cmap_slot(bytes, count, head)?,
    };
    let mut cmap = Vec::with_capacity(28 + mappings.len() * 12);
    cmap.extend_from_slice(&[0, 0, 0, 1, 0, 3, 0, 10, 0, 0, 0, 12, 0, 12, 0, 0]);
    cmap.extend_from_slice(&(16_u32 + u32::try_from(mappings.len()).ok()? * 12).to_be_bytes());
    cmap.extend_from_slice(&0_u32.to_be_bytes());
    cmap.extend_from_slice(&u32::try_from(mappings.len()).ok()?.to_be_bytes());
    for (&ch, &gid) in mappings {
        cmap.extend_from_slice(&ch.to_be_bytes());
        cmap.extend_from_slice(&ch.to_be_bytes());
        cmap.extend_from_slice(&gid.to_be_bytes());
    }
    while !bytes.len().is_multiple_of(4) {
        bytes.push(0);
    }
    let offset = u32::try_from(bytes.len()).ok()?;
    let checksum = |data: &[u8]| {
        data.chunks(4).fold(0_u32, |sum, c| {
            let mut word = [0; 4];
            for (a, b) in word.iter_mut().zip(c) {
                *a = *b;
            }
            sum.wrapping_add(u32::from_be_bytes(word))
        })
    };
    bytes.get_mut(entry + 4..entry + 8)?.copy_from_slice(&checksum(&cmap).to_be_bytes());
    bytes.get_mut(entry + 8..entry + 12)?.copy_from_slice(&offset.to_be_bytes());
    bytes.get_mut(entry + 12..entry + 16)?.copy_from_slice(&u32::try_from(cmap.len()).ok()?.to_be_bytes());
    bytes.extend_from_slice(&cmap);
    // SFNT directories are sorted by tag. Some readers tolerate the unsorted directory of
    // a PDF subset, but shaping engines may binary-search it and otherwise miss the cmap.
    // Adding a slot increased the directory count; include the new record in this sort.
    let tables = usize::from(u16::from_be_bytes(bytes.get(4..6)?.try_into().ok()?));
    let end = 12usize.checked_add(tables.checked_mul(16)?)?;
    let mut records: Vec<[u8; 16]> = bytes.get(12..end)?.as_chunks::<16>().0.to_vec();
    records.sort_by_key(|r| [r[0], r[1], r[2], r[3]]);
    for (index, record) in records.iter().enumerate() {
        let at = 12 + index * 16;
        bytes.get_mut(at..at + 16)?.copy_from_slice(record);
    }
    if let Some(head) = head {
        bytes.get_mut(head.checked_add(8)?..head.checked_add(12)?)?.fill(0);
        let adjustment = 0xb1b0afba_u32.wrapping_sub(checksum(bytes));
        bytes.get_mut(head + 8..head + 12)?.copy_from_slice(&adjustment.to_be_bytes());
    }
    Some(())
}

/// Reserve a new cmap directory slot, retaining every original table payload.
fn insert_editor_cmap_slot(bytes: &mut Vec<u8>, mut count: usize, mut head: Option<usize>) -> Option<(usize, Option<usize>)> {
    if count >= 256 {
        return None;
    }
    let end = 12usize.checked_add(count.checked_mul(16)?)?;
    bytes.get(..end)?;
    // Keep all original table bytes, shifting them by one directory record.
    for i in 0..count {
        let at = 12 + i * 16;
        let offset = u32::from_be_bytes(bytes.get(at + 8..at + 12)?.try_into().ok()?);
        let len = u32::from_be_bytes(bytes.get(at + 12..at + 16)?.try_into().ok()?);
        if (offset as usize) < end {
            return None;
        }
        bytes.get(offset as usize..offset.checked_add(len)? as usize)?;
    }
    bytes.splice(end..end, [0; 16]);
    for i in 0..count {
        let at = 12 + i * 16;
        let offset = u32::from_be_bytes(bytes.get(at + 8..at + 12)?.try_into().ok()?).checked_add(16)?;
        bytes.get_mut(at + 8..at + 12)?.copy_from_slice(&offset.to_be_bytes());
    }
    head = head.and_then(|offset| offset.checked_add(16));
    bytes.get_mut(end..end + 4)?.copy_from_slice(b"cmap");
    count += 1;
    let count = u16::try_from(count).ok()?;
    let selector = count.ilog2() as u16;
    let range = (1u16.checked_shl(u32::from(selector))?).checked_mul(16)?;
    bytes.get_mut(4..6)?.copy_from_slice(&count.to_be_bytes());
    bytes.get_mut(6..8)?.copy_from_slice(&range.to_be_bytes());
    bytes.get_mut(8..10)?.copy_from_slice(&selector.to_be_bytes());
    bytes.get_mut(10..12)?.copy_from_slice(&count.checked_mul(16)?.checked_sub(range)?.to_be_bytes());
    Some((end, head))
}

fn descriptor_flags(doc: &Document, descriptor: &Dict) -> u32 {
    let value = descriptor.get(b"Flags").and_then(|v| doc.resolve(v).as_f64()).unwrap_or(0.0) as i64;
    u32::try_from(value).unwrap_or(0)
}

/// Most mappings a CMap may add, where each `bfchar` or array-form entry counts one and each sequential
/// range counts two (it covers at least two codes). So a CMap with at most this many codes is kept whole;
/// mappings past the budget are ignored, so a stream of them can't take minutes or gigabytes.
const MAX_CMAP_ENTRIES: usize = 1 << 20;
/// Most codespace or CID ranges kept from a CMap; Adobe's largest published CMaps have a few
/// thousand.
const MAX_CMAP_RANGES: usize = 1 << 16;
/// Largest decoded Encoding or ToUnicode CMap stream read; real CMaps stay well under it, and a larger
/// one is left unread (behind one filter not decoded past it; behind several, see `Reads::decode`).
const MAX_CMAP_BYTES: usize = 16 << 20;
/// Largest decoded `/CIDToGIDMap` stream read: two bytes for each CID below 65,536.
const MAX_CID_TO_GID: usize = 1 << 17;

/// The streams one reading of a font decodes, against the caller's allowance, and whether one was
/// left unread because that allowance was spent.
struct Reads<'a> {
    doc: &'a Document,
    budget: &'a mut DecodeBudget,
    refused: bool,
}

impl<'a> Reads<'a> {
    fn new(doc: &'a Document, budget: &'a mut DecodeBudget) -> Self {
        Self { doc, budget, refused: false }
    }

    /// `stream` decoded within `max` and the allowance, its `/DecodeParms` read where they are given
    /// by reference too, through a view of the stream that copies no more of its dictionary than
    /// its filters and parameters; `None` when it can't be, noting when the allowance is why.
    ///
    /// Each of its filter stages is held to `max`, as a decode without an allowance holds it, and
    /// the stages together to `max` for each of them ([`DecodeBudget::decode_stages_within`]): a
    /// map of 65,536 CIDs behind ASCIIHex and Flate, its Flate data smaller than the map, makes
    /// all of `MAX_CID_TO_GID` in its last stage, with the hex stage's output on top. So a stream
    /// reads here when it reads without an allowance and what is left pays for it. A stream with a
    /// stage past `max` is unread. When what is left is more than what the stages before that one
    /// made and `max`, it is charged those two and isn't refused; otherwise, with more left than
    /// the stages' total (behind one filter, `max`), it is charged that total and isn't refused;
    /// with no more left than that total, it spends all of it and counts as refused. Only what
    /// the allowance counts as refused ([`DecodeBudget::refused`]) is noted: a read that fails
    /// without one, such as an empty stream behind a filter nothing decodes, fails the same with
    /// more left, and callers that refuse on that count must agree with [`Metrics::past_allowance`].
    fn decode(&mut self, stream: &Stream, max: usize) -> Option<Vec<u8>> {
        let refused = self.budget.refused();
        match self.budget.decode_stages_within(self.doc, stream, max) {
            Ok(data) => Some(data),
            Err(_) => {
                self.refused |= self.budget.refused() > refused;
                None
            }
        }
    }
}

/// Most Type 3 glyph descriptions read for their `d1` box. A simple font shows at most 256 codes.
const MAX_TYPE3_GLYPHS: usize = 256;
/// Largest decoded Type 3 glyph description read for its `d1` box; a larger one is skipped.
const MAX_TYPE3_GLYPH_BYTES: usize = 64 << 10;
/// Decoded bytes all of one font's glyph descriptions may take together.
const MAX_TYPE3_FONT_BYTES: usize = 4 << 20;
/// Farthest a Type 3 glyph box reaches from the baseline, in text space per unit of font size. A
/// bitmap font drawn in page units at `0.01 Tf` is a few thousand; past this a box is garbage, and
/// clamping it keeps the run boxes built from it finite.
const MAX_TYPE3_EXTENT: f64 = 1e6;

/// The union of the boxes a Type 3 font's glyph descriptions declare with `d1` (ISO 32000-2
/// §9.6.4, Table 111), in glyph space, and whether every description chosen was read; `None` when
/// no glyph declares one (`d0` glyphs don't). The descriptions the encoding's `/Differences`
/// names are chosen, since it "shall specify the complete character encoding" (Table 110); only a
/// font without one has its first descriptions chosen. Reads at most [`MAX_TYPE3_GLYPHS`]
/// descriptions within [`MAX_TYPE3_FONT_BYTES`], each charged to the reading's allowance too.
fn type3_glyph_box(doc: &Document, font: &Dict, reads: &mut Reads<'_>) -> Option<([f64; 4], bool)> {
    let procs = dict(doc, font.get(b"CharProcs"))?;
    let mut names: Vec<&[u8]> = Vec::new();
    // Whether every glyph that can be drawn is read; if not, the union may be short of them.
    let mut complete = true;
    let encoding = dict(doc, font.get(b"Encoding"));
    // A base encoding reaches glyphs `/Differences` doesn't name, which Type 3 doesn't provide for (its
    // `/Differences` "shall specify the complete character encoding", Table 110): those boxes go unread.
    if encoding.as_ref().is_some_and(|e| e.contains(b"BaseEncoding")) {
        complete = false;
    }
    let diffs = encoding.as_ref().and_then(|e| e.get(b"Differences")).map(|d| doc.resolve(d));
    for name in diffs.as_deref().and_then(Object::as_array).into_iter().flatten().filter_map(Object::as_name) {
        if procs.get(name).is_none() || names.contains(&name) {
            continue;
        }
        if names.len() >= MAX_TYPE3_GLYPHS {
            complete = false;
            break;
        }
        names.push(name);
    }
    let chosen: Vec<&Object> = if names.is_empty() {
        complete = procs.len() <= MAX_TYPE3_GLYPHS;
        procs.iter().take(MAX_TYPE3_GLYPHS).map(|(_, proc)| proc).collect()
    } else {
        names.iter().filter_map(|n| procs.get(n)).collect()
    };
    // What is left of the font's own total: the descriptions decode against the reading's
    // allowance, which charges them, and each within what is left of this.
    let mut left = MAX_TYPE3_FONT_BYTES;
    let mut union: Option<[f64; 4]> = None;
    for proc in chosen {
        let Object::Stream(s) = &*doc.resolve(proc) else { continue };
        // Once the reading's allowance is spent the rest go unread, before their parameters are
        // resolved.
        if reads.budget.refuses(s) {
            reads.refused = true;
            complete = false;
            break;
        }
        let before = reads.budget.remaining();
        let refused = reads.budget.refused();
        let read = reads.budget.decode_with_damage(doc, s, MAX_TYPE3_GLYPH_BYTES.min(left)).map(|(data, _)| data);
        left = left.saturating_sub(before.saturating_sub(reads.budget.remaining()));
        let Ok(data) = read else {
            // As in `Reads::decode`, only a refusal the allowance counts: a description that fails
            // without one (an empty one nothing decodes, once the allowance is spent) leaves the
            // rest to be read, or refused above.
            if reads.budget.refused() > refused {
                // The rest go unread too, for want of the reading's allowance.
                reads.refused = true;
                complete = false;
                break;
            }
            if left == 0 {
                // The rest go unread too.
                complete = false;
                break;
            }
            continue;
        };
        if let Some([llx, lly, urx, ury]) = d1_box(&data) {
            let r = [llx.min(urx), lly.min(ury), llx.max(urx), lly.max(ury)];
            union = Some(union.map_or(r, |u| [u[0].min(r[0]), u[1].min(r[1]), u[2].max(r[2]), u[3].max(r[3])]));
        }
    }
    union.map(|u| (u, complete))
}

/// The glyph box `llx lly urx ury` of a glyph description that begins with `wx wy llx lly urx ury
/// d1`; `None` for `d0` or anything else first.
fn d1_box(data: &[u8]) -> Option<[f64; 4]> {
    let mut lexer = pdfcraft_cos::Lexer::new(data, 0);
    let mut operands = [0.0; 6];
    for slot in &mut operands {
        lexer.skip_ws();
        *slot = std::str::from_utf8(lexer.token()).ok()?.parse::<f64>().ok().filter(|v| v.is_finite())?;
    }
    lexer.skip_ws();
    (lexer.token() == b"d1").then(|| [operands[2], operands[3], operands[4], operands[5]])
}

/// The lowest and highest text-space y of the glyph-space box `r` under a font matrix whose
/// y column is `b`, `d`, `f` (§9.2.4): a flipped matrix (`d < 0`) turns the box over. `None`
/// when the box has no height in text space or the numbers overflow; clamped to
/// [`MAX_TYPE3_EXTENT`].
fn text_y_extent(r: [f64; 4], b: f64, d: f64, f: f64) -> Option<(f64, f64)> {
    let ys = [(r[0], r[1]), (r[2], r[1]), (r[0], r[3]), (r[2], r[3])].map(|(x, y)| b * x + d * y + f);
    let lo = ys.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = ys.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    (lo.is_finite() && hi.is_finite() && hi > lo).then_some((lo.max(-MAX_TYPE3_EXTENT), hi.min(MAX_TYPE3_EXTENT)))
}

/// Code → Unicode of a font. Explicit mappings and sequential ranges are kept as declared, so a range
/// costs one record however many codes it covers; where two overlap, the one declared later wins.
#[derive(Clone, Debug, Default, PartialEq)]
struct Unicode {
    /// Simple fonts: the encoding table and `/Differences`, which ToUnicode overrides.
    encoding: HashMap<u32, String>,
    /// Simple fonts: the codes a `/Differences` name sets, read or not.
    differences: HashSet<u32>,
    /// `bfchar` and array-form entries: the text of each code, with the declaration order of its last one.
    explicit: HashMap<u32, (u32, String)>,
    /// Sequential `bfrange` records, in declaration order.
    ranges: Vec<BfRange>,
    /// Which record covers each stretch of codes; see [`cover_index`].
    cover: Vec<(u64, Option<usize>)>,
    /// The latest-declared range covering each code below 65 536, as an index into `ranges` (`u32::MAX` for
    /// none); empty without ranges. See [`owners_below_64k`].
    low: Vec<u32>,
    /// One bit per code below 65 536 that has an explicit entry; empty without any. A miss then skips the
    /// hash lookup. See [`bit_set_below_64k`].
    explicit_low: Vec<u64>,
    /// Codes of `encoding` whose text is a reading of numbered glyph names, not stated by the font.
    guessed: HashSet<u32>,
}

/// A sequential `bfrange`: code `lo + k` (up to `hi`) maps to `units` with its last unit moved on by `k`.
#[derive(Clone, Debug, PartialEq)]
struct BfRange {
    lo: u32,
    hi: u32,
    /// Declaration order, shared with the explicit entries.
    seq: u32,
    units: Box<[u16]>,
}

impl Unicode {
    /// Whether `code` may have an explicit entry; false is certain for codes below 65 536 without one.
    #[inline]
    fn may_be_explicit(&self, code: u32) -> bool {
        code >= 0x1_0000 || self.explicit_low.get(code as usize / 64).is_some_and(|w| (*w >> (code % 64)) & 1 == 1)
    }

    /// The latest-declared range that covers `code`.
    #[inline]
    fn covering(&self, code: u32) -> Option<&BfRange> {
        if code < 0x1_0000 {
            return self.ranges.get(*self.low.get(code as usize)? as usize);
        }
        let step = self.cover.partition_point(|&(start, _)| start <= u64::from(code));
        let &(_, record) = self.cover.get(step.checked_sub(1)?)?;
        self.ranges.get(record?)
    }

    /// The text of `code`: its explicit entry, unless a range declared after it covers the code;
    /// otherwise the covering range, otherwise the encoding.
    #[inline]
    fn text(&self, code: u32) -> Option<Cow<'_, str>> {
        let range = self.covering(code);
        let explicit = if self.may_be_explicit(code) { self.explicit.get(&code) } else { None };
        if let Some((seq, text)) = explicit
            && range.is_none_or(|r| r.seq < *seq)
        {
            return Some(Cow::Borrowed(text.as_str()));
        }
        match range {
            Some(r) => Some(Cow::Owned(r.text_at(code))),
            None => self.encoding.get(&code).map(|t| Cow::Borrowed(t.as_str())),
        }
    }
}

impl BfRange {
    /// The text of `code`, which lies in this range.
    fn text_at(&self, code: u32) -> String {
        // The offset is below 65 536 (the width limit in `parse_to_unicode`), so truncating it is exact.
        let offset = code.saturating_sub(self.lo) as u16;
        let last = self.units.len().saturating_sub(1);
        let units = self.units.iter().enumerate().map(|(i, &u)| if i == last { u.wrapping_add(offset) } else { u });
        char::decode_utf16(units).map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
    }

    /// The lowest code of this range whose own text is `c` and that `valid` accepts. Only a single
    /// unit (a BMP character, or U+FFFD through a surrogate unit) or a surrogate pair can decode to
    /// one character `c`; longer destinations always decode to several.
    fn first_code(&self, c: char, valid: impl Fn(u32) -> bool) -> Option<u32> {
        let width = self.hi.checked_sub(self.lo)?;
        match &*self.units {
            [base] if c == '\u{FFFD}' => {
                // The offsets whose unit is a surrogate or U+FFFD, in order; each decodes to U+FFFD.
                let mut cursor = 0u32;
                loop {
                    let unit = (u32::from(*base) + cursor) & 0xFFFF;
                    let offset = cursor.checked_add(match unit {
                        0..=0xD7FF => 0xD800 - unit,
                        0xD800..=0xDFFF | 0xFFFD => 0,
                        0xE000..=0xFFFC => 0xFFFD - unit,
                        _ => 0x1_0000 - unit + 0xD800,
                    })?;
                    if offset > width {
                        return None;
                    }
                    if let Some(code) = self.lo.checked_add(offset)
                        && valid(code)
                    {
                        return Some(code);
                    }
                    cursor = offset.checked_add(1)?;
                }
            }
            [base] => {
                let offset = u32::from(u16::try_from(u32::from(c)).ok()?.wrapping_sub(*base));
                let code = self.lo.checked_add(offset).filter(|_| offset <= width)?;
                valid(code).then_some(code)
            }
            [lead, last] => {
                let v = u32::from(c).checked_sub(0x1_0000)?;
                if u32::from(*lead) != 0xD800 + (v >> 10) {
                    return None;
                }
                let low = u16::try_from(0xDC00 + (v & 0x3FF)).ok()?;
                let offset = u32::from(low.wrapping_sub(*last));
                let code = self.lo.checked_add(offset).filter(|_| offset <= width)?;
                valid(code).then_some(code)
            }
            _ => None,
        }
    }
}

/// A token of a CMap stream (PostScript syntax, ISO 32000-2 §9.10.3).
#[derive(Debug, PartialEq)]
enum Tok<'a> {
    /// A `<…>` string; `None` when it isn't an even number of hex digits.
    Hex(Option<Vec<u8>>),
    Open,
    Close,
    /// An operator, number or name (with its `/`), a `(…)` string or a `<<`/`>>`.
    Word(&'a [u8]),
}

/// Splits a CMap into tokens without assuming whitespace between them (`<01><0041>` is two
/// strings), skipping `%` comments.
struct Lexer<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Lexer<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn at(&self, i: usize) -> Option<u8> {
        self.data.get(i).copied()
    }
}

fn is_cmap_space(b: u8) -> bool {
    matches!(b, 0 | b'\t' | b'\n' | 0x0c | b'\r' | b' ')
}

fn is_cmap_delimiter(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

impl<'a> Iterator for Lexer<'a> {
    type Item = Tok<'a>;

    fn next(&mut self) -> Option<Tok<'a>> {
        loop {
            let b = self.at(self.pos)?;
            if is_cmap_space(b) {
                self.pos += 1;
            } else if b == b'%' {
                while self.at(self.pos).is_some_and(|c| c != b'\n' && c != b'\r') {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
        let start = self.pos;
        let b = self.at(start)?;
        self.pos += 1;
        match b {
            b'[' => Some(Tok::Open),
            b']' => Some(Tok::Close),
            b'<' | b'>' if self.at(self.pos) == Some(b) => {
                self.pos += 1;
                Some(Tok::Word(self.data.get(start..self.pos)?))
            }
            b'<' => {
                let mut digits = Vec::new();
                let mut valid = true;
                loop {
                    match self.at(self.pos) {
                        // Unterminated: what's left is one bad string.
                        None => return Some(Tok::Hex(None)),
                        Some(b'>') => break,
                        Some(c) if is_cmap_space(c) => {}
                        Some(c) => match (c as char).to_digit(16) {
                            // A hex digit is below 16, so it fits a u8.
                            Some(d) => digits.push(d as u8),
                            None => valid = false,
                        },
                    }
                    self.pos += 1;
                }
                self.pos += 1;
                if !valid || digits.is_empty() || !digits.len().is_multiple_of(2) {
                    return Some(Tok::Hex(None));
                }
                // `chunks` never yields an empty slice, so `p[0]` exists.
                Some(Tok::Hex(Some(digits.chunks(2).map(|p| p[0] << 4 | p.get(1).copied().unwrap_or(0)).collect())))
            }
            b'(' => {
                // Literal strings nest and escape their parentheses; only skipping them matters.
                let mut depth = 1usize;
                while depth > 0 {
                    match self.at(self.pos) {
                        None => break,
                        Some(b'\\') => self.pos += 1,
                        Some(b'(') => depth += 1,
                        Some(b')') => depth -= 1,
                        _ => {}
                    }
                    self.pos += 1;
                }
                Some(Tok::Word(self.data.get(start..self.pos.min(self.data.len()))?))
            }
            _ => {
                // A name keeps its `/`; other delimiters (`)`, `>`, `{`, `}`) stand alone.
                if b == b'/' || !is_cmap_delimiter(b) {
                    while self.at(self.pos).is_some_and(|c| !is_cmap_space(c) && !is_cmap_delimiter(c)) {
                        self.pos += 1;
                    }
                }
                Some(Tok::Word(self.data.get(start..self.pos)?))
            }
        }
    }
}

fn be(b: &[u8]) -> u32 {
    b.iter().fold(0u32, |a, x| (a << 8) | u32::from(*x))
}

fn style_from_name(name: &str) -> (bool, bool) {
    let name = name.to_ascii_lowercase();
    let name = name.split_once('+').map_or(name.as_str(), |(_, n)| n);
    (
        ["bold", "black", "heavy", "semibold", "demi"].iter().any(|s| name.contains(s)),
        ["italic", "oblique", "slanted"].iter().any(|s| name.contains(s)),
    )
}

/// The next entry of a `begin… end…` section: `N` tokens, or `None` at its `end` operator or
/// the end of the stream.
fn entry<'a, const N: usize>(toks: &mut Lexer<'a>, end: &[u8]) -> Option<[Tok<'a>; N]> {
    let mut out = Vec::with_capacity(N);
    for _ in 0..N {
        match toks.next()? {
            Tok::Word(w) if w == end => return None,
            t => out.push(t),
        }
    }
    out.try_into().ok()
}

fn number(t: &Tok) -> Option<u32> {
    match t {
        Tok::Word(w) => std::str::from_utf8(w).ok()?.parse().ok(),
        _ => None,
    }
}

/// Does `name` name a CMap that writes vertically? Every predefined CMap that does (ISO 32000-2
/// §9.7.5.2, Table 116) is named `V`, the vertical form of `H`, or ends in `-V` (`Identity-V`,
/// `UniJIS-UCS2-V` and the like), and the renderer lays out its text as a column. A name that
/// isn't predefined but ends in `-V` is taken as vertical too, though the renderer can't load it
/// and lays out its text as a row or draws none.
pub fn vertical_cmap_name(name: &[u8]) -> bool {
    name == b"V" || name.ends_with(b"-V")
}

/// The font's `/BaseFont` (a Type 3 font's descriptor `/FontName` when it has none), read without
/// building its metrics, so it decodes no CMap.
pub fn base_font_name(doc: &Document, font: &Dict) -> String {
    font.name(b"BaseFont")
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .or_else(|| {
            (font.name(b"Subtype") == Some(b"Type3"))
                .then(|| dict(doc, font.get(b"FontDescriptor")))
                .flatten()
                .and_then(|d| d.name(b"FontName").map(|name| String::from_utf8_lossy(name).into_owned()))
        })
        .unwrap_or_default()
}

/// Codespace ranges and CID mappings from an embedded CMap stream, at most
/// [`MAX_CMAP_RANGES`] of each (every glyph searches them).
#[allow(clippy::type_complexity)]
fn parse_cmap(data: &[u8]) -> (Vec<(usize, Vec<u8>, Vec<u8>)>, Vec<(u32, u32, u32)>, bool) {
    let (mut spaces, mut cids) = (Vec::new(), Vec::new());
    let mut dropped = false;
    let mut seen = HashSet::new();
    let mut toks = Lexer::new(data);
    while let Some(t) = toks.next() {
        match t {
            Tok::Word(b"begincodespacerange") => {
                while let Some([lo, hi]) = entry(&mut toks, b"endcodespacerange") {
                    if let (Tok::Hex(Some(lo)), Tok::Hex(Some(hi))) = (lo, hi) {
                        // A code is at most four bytes; a repeated range can never match first, so it only costs every glyph a comparison.
                        if lo.len() != hi.len() || !(1..=4).contains(&lo.len()) || spaces.len() >= MAX_CMAP_RANGES {
                            dropped = true;
                        } else if seen.insert((lo.clone(), hi.clone())) {
                            spaces.push((lo.len(), lo, hi));
                        }
                    }
                }
            }
            Tok::Word(b"begincidrange") => {
                while let Some([lo, hi, c]) = entry(&mut toks, b"endcidrange") {
                    if let (Tok::Hex(Some(lo)), Tok::Hex(Some(hi)), Some(c)) = (&lo, &hi, number(&c))
                        && cids.len() < MAX_CMAP_RANGES
                    {
                        cids.push((be(lo), be(hi), c));
                    }
                }
            }
            Tok::Word(b"begincidchar") => {
                while let Some([code, c]) = entry(&mut toks, b"endcidchar") {
                    if let (Tok::Hex(Some(code)), Some(c)) = (&code, number(&c))
                        && cids.len() < MAX_CMAP_RANGES
                    {
                        cids.push((be(code), be(code), c));
                    }
                }
            }
            _ => {}
        }
    }
    spaces.sort_by_key(|s| s.0);
    (spaces, cids, dropped)
}

impl Metrics {
    /// Metrics for text without a usable font (Helvetica-like).
    pub fn fallback() -> Self {
        Metrics {
            codes: Codes::One,
            first: 0,
            widths: Vec::new(),
            cid_widths: HashMap::new(),
            cid_ranges: Spans::default(),
            cid_map: Spans::default(),
            default: 500.0,
            explicit_default: false,
            std14: Some(crate::Std14::Helvetica),
            std14_named: false,
            scale: 0.001,
            ascent: 0.9,
            descent: -0.25,
            composite: false,
            type3: false,
            unicode: Unicode { encoding: (32..127u8).map(|c| (u32::from(c), char::from(c).to_string())).collect(), ..Unicode::default() },
            base_font: "Helvetica".into(),
            subset: false,
            bold: false,
            italic: false,
            slanted: false,
            visual_order: false,
            code_len: 1,
            explicit_reverse: (32..127u8).map(|c| (char::from(c), u32::from(c))).collect(),
            cluster_reverse: Clusters::default(),
            outlined_cids: Vec::new(),
            glyph_codes: None,
            glyphless: false,
            past_allowance: false,
            codespaces_dropped: false,
        }
    }

    /// The metrics of `font`. Each stream they come from decodes within its own limit (16 MiB for
    /// a CMap or a program, 4 MiB for a Type 3 font's glyph descriptions together), and again on
    /// every call: a caller that reads many fonts, or one font many times, shares an allowance
    /// through [`Metrics::from_dict_within`].
    pub fn from_dict(doc: &Document, font: &Dict) -> Self {
        // No total, so nothing is refused: each stream stays within its own limit, as it always has.
        Self::from_dict_within(doc, font, &mut DecodeBudget::new(usize::MAX, 0))
    }

    /// [`Metrics::from_dict`], decoding against `budget`, which the caller shares across the fonts
    /// it reads (a page's, say): each stream pays for what it decodes, usable or not. A stream the
    /// allowance can't pay for is left unread, and [`Metrics::past_allowance`] says so.
    pub fn from_dict_within(doc: &Document, font: &Dict, budget: &mut DecodeBudget) -> Self {
        Self::from_dict_with_glyphless(doc, font, budget, None)
    }

    fn from_dict_with_glyphless(doc: &Document, font: &Dict, budget: &mut DecodeBudget, known_glyphless: Option<bool>) -> Self {
        let mut reads = Reads::new(doc, budget);
        let mut m = Self::read_metrics(doc, font, &mut reads);
        let base = base_font_name(doc, font);
        m.subset = base.len() > 7 && base.as_bytes()[6] == b'+' && base[..6].bytes().all(|b| b.is_ascii_uppercase());
        let (bold, italic) = style_from_name(&base);
        m.bold |= bold;
        m.italic |= italic;
        m.slanted |= italic;
        m.base_font = base;
        m.glyphless = has_glyphless_font_name(doc, font);
        if m.composite && !m.glyphless {
            let (outlines, structural_glyphless) = composite_outlines_and_glyphless(doc, font, m.subset, known_glyphless, &mut reads);
            m.outlined_cids = outlines;
            m.glyphless = structural_glyphless;
        }
        m.code_len = match &m.codes {
            Codes::One => 1,
            Codes::Two => 2,
            Codes::Ranges(r) => r.last().map_or(2, |x| x.0.clamp(1, 4)),
        };
        m.unicode = unicode_map(doc, font, m.composite, &mut reads);
        if m.std14.is_some() && !m.glyphless {
            embedded_widths(doc, font, &mut m, &mut reads);
        }
        if !m.composite && m.subset && !m.glyphless {
            m.glyph_codes = codes_with_glyphs(doc, font, &m.unicode, &mut reads);
        }
        m.past_allowance = reads.refused;
        let mut reverse = HashMap::new();
        for (&code, text) in m.unicode.explicit.iter().map(|(c, (_, t))| (c, t)).chain(m.unicode.encoding.iter()) {
            if let Some(ch) = only_char(text)
                && m.shows(code, ch)
                && !m.text_is_guess(code)
            {
                keep(&mut reverse, ch, code);
            }
        }
        m.explicit_reverse = reverse;
        // Only a font known to be laid out in visual order counts: a missing GSUB proves nothing
        // (bare CFF and subset fonts often drop it), and the font program is never decoded here.
        if legacy_indic_font(&m.base_font) {
            let indic = |c: char| matches!(u32::from(c), 0x0900..=0x0D7F);
            m.visual_order = m.unicode.explicit.values().any(|(_, t)| t.chars().any(indic))
                || m.unicode.encoding.values().any(|t| t.chars().any(indic))
                || m.unicode.ranges.iter().any(|r| r.units.iter().any(|&u| matches!(u, 0x0900..=0x0D7F)));
        }
        m
    }

    fn read_metrics(doc: &Document, font: &Dict, reads: &mut Reads<'_>) -> Self {
        let mut m = Metrics::fallback();
        m.std14 = None;
        let subtype = font.get(b"Subtype").map(|kind| doc.resolve(kind));
        let subtype = subtype.as_deref().and_then(Object::as_name).unwrap_or(b"Type1");
        m.type3 = subtype == b"Type3";
        let descriptor;
        // A Type 3 font measured from its glyph descriptions' `d1` boxes or its `/FontBBox` (see below).
        let mut type3_measured = false;
        if subtype == b"Type0" {
            m.composite = true;
            m.default = 1000.0;
            m.codes = Codes::Two;
            if let Some(e) = font.get(b"Encoding").map(|e| doc.resolve(e))
                && let Object::Stream(s) = &*e
                && let Some(data) = reads.decode(s, MAX_CMAP_BYTES)
            {
                let (spaces, cids, dropped) = parse_cmap(&data);
                m.codespaces_dropped = dropped;
                if !spaces.is_empty() {
                    m.codes = Codes::Ranges(spaces);
                }
                m.cid_map = Spans::new(cids);
            }
            let desc = font
                .get(b"DescendantFonts")
                .map(|d| doc.resolve(d))
                .and_then(|a| a.as_array().and_then(|a| a.first().cloned()))
                .and_then(|d| doc.resolve(&d).as_dict().cloned())
                .unwrap_or_default();
            if let Some(dw) = desc.get(b"DW").and_then(|d| doc.resolve(d).as_f64()) {
                m.default = dw;
                m.explicit_default = true;
            }
            if let Some(w) = desc.get(b"W").map(|w| doc.resolve(w)).and_then(|w| w.as_array().cloned()) {
                let mut ranges = Vec::new();
                let mut i = 0;
                while i < w.len() {
                    let Some(c0) = doc.resolve(&w[i]).as_f64().map(|v| v as u32) else { break };
                    match w.get(i + 1).map(|o| doc.resolve(o)) {
                        Some(a) if a.as_array().is_some() => {
                            for (k, x) in a.as_array().into_iter().flatten().enumerate() {
                                // A run past the last CID ends there: wrapping would give CID 0 its width.
                                let Some(cid) = u32::try_from(k).ok().and_then(|k| c0.checked_add(k)) else { break };
                                if let Some(v) = doc.resolve(x).as_f64() {
                                    m.cid_widths.insert(cid, v);
                                }
                            }
                            i += 2;
                        }
                        Some(c1) => {
                            if let (Some(c1), Some(v)) = (c1.as_f64(), w.get(i + 2).and_then(|x| doc.resolve(x).as_f64()))
                                && ranges.len() < MAX_CMAP_ENTRIES
                            {
                                ranges.push((c0, c1 as u32, v));
                            }
                            i += 3;
                        }
                        None => break,
                    }
                }
                m.cid_ranges = Spans::new(ranges);
            }
            descriptor = dict(doc, desc.get(b"FontDescriptor"));
        } else {
            m.first = font.get(b"FirstChar").and_then(|f| doc.resolve(f).as_f64()).unwrap_or(0.0).max(0.0) as u32;
            m.widths = nums(doc, font.get(b"Widths"));
            descriptor = dict(doc, font.get(b"FontDescriptor"));
            m.default = descriptor.as_ref().and_then(|d| d.get(b"MissingWidth")).and_then(|w| doc.resolve(w).as_f64()).unwrap_or(0.0);
            if subtype == b"Type3" {
                if let [a, b, _, d, _, f] = nums(doc, font.get(b"FontMatrix"))[..] {
                    m.scale = a;
                    // The glyphs' own boxes first: a bitmap font's `/FontBBox` is often all zero
                    // or one unit high, while each `d1` declares the box its glyph fills.
                    // Each `d1` box "shall be correct" (Table 111), so their union is used as
                    // declared, only widened to reach the baseline: a font of small glyphs gets a
                    // small box. A `/FontBBox` is often one unit high, so it keeps the 0.5 / 0.1 em
                    // minimum.
                    // A union cut short by a limit may miss glyphs that are drawn, so a nonzero
                    // `/FontBBox` comes first then; all zero, the partial union is still better
                    // than no box. A box with no height in text space gives way to the next.
                    let glyphs = type3_glyph_box(doc, font, reads);
                    // All zero: no assumption about glyph sizes (Table 110).
                    let bbox = <[f64; 4]>::try_from(nums(doc, font.get(b"FontBBox"))).ok().filter(|r| r.iter().any(|&v| v != 0.0));
                    let union = |complete: bool| glyphs.filter(|g| g.1 == complete).map(|(r, _)| (r, 0.0, 0.0));
                    let candidates = [union(true), bbox.map(|r| (r, 0.5, -0.1)), union(false)];
                    if let Some(((lo, hi), min_ascent, max_descent)) =
                        candidates.into_iter().flatten().find_map(|(r, up, down)| text_y_extent(r, b, d, f).map(|e| (e, up, down)))
                    {
                        m.ascent = hi.max(min_ascent);
                        m.descent = lo.min(max_descent);
                        type3_measured = true;
                    }
                }
            } else if m.widths.is_empty() {
                let base = String::from_utf8_lossy(font.name(b"BaseFont").unwrap_or(b"")).into_owned();
                // The real face, bold and italic included: the published metrics differ by style,
                // so Times-Bold is not Times-Roman and neither is Helvetica scaled.
                let recognised = crate::Std14::recognise(&base);
                m.std14_named = matches!(recognised, Some((_, crate::Std14Match::Alias)));
                m.std14 = recognised.map(|(face, _)| face).or(Some(crate::Std14::Helvetica));
            }
        }
        if let Some(d) = descriptor {
            let flags = descriptor_flags(doc, &d);
            let angle = d.get(b"ItalicAngle").and_then(|v| doc.resolve(v).as_f64()).unwrap_or(0.0);
            let weight = d.get(b"FontWeight").and_then(|v| doc.resolve(v).as_f64()).unwrap_or(0.0);
            m.italic |= flags & 64 != 0 || angle.abs() > 0.1;
            m.slanted |= angle.abs() > 0.1;
            m.bold |= flags & 262_144 != 0 || weight >= 600.0;
            // Type 3 descriptors may omit these metrics; the glyph-space FontBBox still applies.
            let ascent = d.get(b"Ascent").and_then(|v| doc.resolve(v).as_f64());
            let descent = d.get(b"Descent").and_then(|v| doc.resolve(v).as_f64());
            // Fonts often claim 0; never shrink the glyph box below a sensible minimum.
            // A Type 3 font measured from its glyphs' `d1` boxes or its `/FontBBox` keeps those:
            // they are in glyph space and go through its font matrix, while a descriptor's
            // /Ascent and /Descent are optional for Type 3 (Table 120) and read here as 1000-unit
            // values, whatever the matrix.
            if (ascent.is_some() && !type3_measured) || subtype != b"Type3" {
                let a = ascent.unwrap_or(0.0) / 1000.0;
                m.ascent = if a > 0.3 { a.min(1.5) } else { 0.9 };
            }
            if (descent.is_some() && !type3_measured) || subtype != b"Type3" {
                let de = descent.unwrap_or(0.0) / 1000.0;
                m.descent = if de < -0.05 { de.max(-0.6) } else { -0.25 };
            }
        }
        m
    }

    /// Split a string into `(code, byte length)`.
    pub fn codes(&self, s: &[u8]) -> Vec<(u32, usize)> {
        let mut out = Vec::with_capacity(s.len());
        let mut i = 0;
        while i < s.len() {
            let len = match &self.codes {
                Codes::One => 1,
                Codes::Two => 2,
                Codes::Ranges(r) => r
                    .iter()
                    .find(|(len, lo, hi)| s.get(i..i + len).is_some_and(|b| b.iter().zip(lo.iter().zip(hi)).all(|(x, (l, h))| x >= l && x <= h)))
                    .map_or(r.first().map_or(1, |x| x.0), |x| x.0),
            };
            let len = len.min(s.len() - i).max(1);
            out.push((be(&s[i..i + len]), len));
            i += len;
        }
        out
    }

    pub(crate) fn cid(&self, code: u32) -> u32 {
        if self.cid_map.is_empty() {
            return code;
        }
        self.cid_map.find(code).map_or(0, |(lo, _, c)| c.saturating_add(code.saturating_sub(*lo)))
    }

    /// The advance of `code` in text space per unit of font size.
    pub fn width(&self, code: u32) -> f64 {
        if self.composite {
            let cid = self.cid(code);
            let w = self.cid_widths.get(&cid).copied().or_else(|| self.cid_ranges.find(cid).map(|r| r.2));
            return w.unwrap_or(self.default) * self.scale;
        }
        if let Some(w) = code.checked_sub(self.first).and_then(|i| self.widths.get(i as usize)) {
            return w * self.scale;
        }
        match self.std14 {
            // A font with no /Widths is one of the standard 14; use its published metrics.
            // Codes the font's encoding leaves undefined fall back to /MissingWidth.
            Some(f) => match u8::try_from(self.std14_code(f, code)).map(|c| f.width(c)).unwrap_or(0.0) {
                0.0 => self.default * self.scale,
                w => w / 1000.0,
            },
            None => self.default * self.scale,
        }
    }

    /// Whether [`Metrics::width`] of `code` is a width the font declares: a `/Widths` entry (or
    /// the embedded program's advance where `/Widths` is absent), a `/W` entry or an explicit
    /// `/DW`, or the published metrics of the standard-14 face `/BaseFont` names. It is not for a
    /// `/MissingWidth`, the implied `/DW` of 1000, or a standard-14 face guessed from the name.
    pub fn width_declared(&self, code: u32) -> bool {
        if self.composite {
            let cid = self.cid(code);
            return self.explicit_default || self.cid_widths.contains_key(&cid) || self.cid_ranges.find(cid).is_some();
        }
        if code.checked_sub(self.first).and_then(|i| self.widths.get(i as usize)).is_some() {
            return true;
        }
        match self.std14.filter(|_| self.std14_named) {
            Some(f) => u8::try_from(self.std14_code(f, code)).is_ok_and(|c| f.width(c) != 0.0),
            None => false,
        }
    }

    /// Where the standard-14 table, indexed by WinAnsi, holds the glyph `code` draws in this font:
    /// its encoding (base and `/Differences`) names the glyph, so a remapped code is measured as
    /// the glyph it now shows (#2894). Symbol and ZapfDingbats are indexed by their own encodings,
    /// and a glyph WinAnsi has no code for keeps the code itself.
    fn std14_code(&self, face: crate::Std14, code: u32) -> u32 {
        if matches!(face, crate::Std14::Symbol | crate::Std14::ZapfDingbats) {
            return code;
        }
        self.unicode.encoding.get(&code).and_then(|t| only_char(t)).and_then(crate::win_ansi_byte).map_or(code, u32::from)
    }

    /// Word spacing applies to the single-byte code 32 (§9.3.3).
    pub fn is_space(&self, code: u32, len: usize) -> bool {
        code == 32 && len == 1
    }
}

impl Metrics {
    /// The text a string shows (codes without a known meaning are left out).
    pub fn decode(&self, s: &[u8]) -> String {
        self.codes(s).into_iter().filter_map(|(c, _)| self.text_of(c)).collect()
    }

    /// The Unicode text of one code, if known.
    #[inline]
    pub fn text_of(&self, code: u32) -> Option<Cow<'_, str>> {
        self.unicode.text(code)
    }

    /// Whether the text of `code` is a reading of its numbered glyph name that the font does not
    /// state: it may be wrong, so it can't prove what was shown.
    pub fn text_is_guess(&self, code: u32) -> bool {
        self.unicode.guessed.contains(&code) && !self.unicode.may_be_explicit(code) && self.unicode.covering(code).is_none()
    }

    /// Whether the font has a glyph for `code` (subset fonts lack the glyphs they don't use).
    /// Only asked for codes the font's Unicode mapping gives: a subset's `ToUnicode` lists the
    /// glyphs it kept, while its `/W` leaves out those of the default width (#1443).
    fn has_glyph(&self, code: u32) -> bool {
        if self.glyphless {
            return false;
        }
        if self.composite {
            let cid = self.cid(code);
            // CID 0 is `.notdef` (an unmapped code lands there too), whatever ToUnicode says: Word
            // maps it to a space and gives it a width, and typing with it draws boxes (#3223).
            if cid == 0 {
                return false;
            }
            // A CID /W leaves out takes /DW, and Skia (Chrome) leaves out every CID of that width: for
            // those, only the subset's program says whether the glyph is there.
            return self.cid_widths.contains_key(&cid)
                || self.cid_ranges.find(cid).is_some()
                || !self.subset
                || self.outlined_cids.get(cid as usize / 64).is_some_and(|w| (*w >> (cid % 64)) & 1 == 1)
                // No readable TrueType program to ask (e.g. CFF or missing): an explicit /DW
                // still says /W may leave out glyphs of that width (#1443).
                || (self.outlined_cids.is_empty() && self.explicit_default);
        }
        // A subset's `/Widths` can give every code a width, the dropped glyphs' too: only its
        // program says which glyphs it kept (#4038).
        let kept = |code: u32| self.glyph_codes.is_none_or(|bits| bits.get(code as usize / 64).is_some_and(|w| (w >> (code % 64)) & 1 == 1));
        match code.checked_sub(self.first).and_then(|i| self.widths.get(i as usize)) {
            // A full font keeps its space whatever `/Widths` says; a subset that gives its space no width has no
            // space glyph (pdfTeX writes 0 for the codes it never uses), and a typed space drawn as code 32 would
            // glue the words together (#6131): the edit sets it as a positioning gap instead. Only when code 32
            // is a space: another glyph a subset puts there keeps its code.
            Some(w) => {
                (*w > 0.0 && kept(code)) || (code == 32 && !(self.subset && self.text_of(code).is_some_and(|t| t.chars().all(char::is_whitespace))))
            }
            None => self.widths.is_empty() && !self.subset,
        }
    }

    /// Whether the embedded program draws an outline for `code`. Known (`Some`) only for a subset
    /// Type 0 font over a readable TrueType program, where a dropped glyph is left empty; `None`
    /// when the program can't tell, for example a simple or CFF font. [`Metrics::encode`] accepts
    /// any code with a `/W` entry (#1443), so a caller that would rather use another subset of the
    /// same face than draw nothing asks this too. An empty space glyph is normal.
    pub fn has_outline(&self, code: u32) -> Option<bool> {
        if !self.composite || self.outlined_cids.is_empty() {
            return None;
        }
        let cid = self.cid(code);
        Some(self.outlined_cids.get(cid as usize / 64).is_some_and(|w| (*w >> (cid % 64)) & 1 == 1))
    }

    /// Whether `code` shows exactly `c` and has a glyph for it.
    fn shows(&self, code: u32, c: char) -> bool {
        self.unicode.text(code).is_some_and(|t| t.chars().eq(std::iter::once(c))) && self.has_glyph(code)
    }

    /// The font's own glyphs for Indic consonant clusters, read on first use.
    fn clusters(&self) -> &IndicClusters {
        self.cluster_reverse.0.get_or_init(|| {
            let explicit = self.unicode.explicit.iter().map(|(&code, (_, text))| (code, text.as_str()));
            IndicClusters::new(explicit, self.cluster_ranges(), |code, text| self.draws_text(code, text))
        })
    }

    fn cluster_ranges(&self) -> impl Iterator<Item = indic_clusters::BfRange<'_>> + Clone {
        self.unicode.ranges.iter().map(|r| indic_clusters::BfRange::new(r.lo, r.hi, &r.units))
    }

    /// Whether `code` shows exactly `text`, which a later entry may have remapped, has a glyph, and
    /// is read back as written: codes are written [`Metrics::code_len`] bytes long, which splits a
    /// shorter one of a mixed-length CMap.
    fn draws_text(&self, code: u32, text: &str) -> bool {
        self.unicode.text(code).is_some_and(|t| t == text)
            && self.has_glyph(code)
            && !self.text_is_guess(code)
            && self.codes(self.written(code, &mut [0; 4])) == [(code, self.code_len)]
    }

    /// The bytes `code` is written as.
    fn written<'a>(&self, code: u32, bytes: &'a mut [u8; 4]) -> &'a [u8] {
        *bytes = code.to_be_bytes();
        &bytes[4 - self.code_len.clamp(1, 4)..]
    }

    /// The bytes that show `text` in this font, or `None` if some character has no code or
    /// no glyph in it, or the metrics were read past their allowance (the caller then substitutes
    /// another font). Empty text needs no verified glyph and always encodes.
    pub fn encode(&self, text: &str) -> Option<Vec<u8>> {
        self.encode_with_dead_ra(text, &[])
    }

    /// [`Metrics::encode`] for text in Indic visual order, where RA + virama starting at a byte
    /// offset in `dead_ra` (ascending) is not a reph (पुनर्, नर्): drawn, it looks like a reph after its
    /// syllable, so only the caller can tell them apart. It gets the font's RA and virama, not its
    /// reph glyph (#2509).
    pub fn encode_with_dead_ra(&self, text: &str, dead_ra: &[usize]) -> Option<Vec<u8>> {
        // A glyphless OCR font has no real letterforms; a refused read cannot establish the mappings
        // or glyphs needed to write new text (empty text still encodes unless glyphless).
        if self.glyphless || (self.past_allowance && !text.is_empty()) {
            return None;
        }
        // The lowest code showing each wanted character. Explicit entries and the encoding are
        // checked one by one; each range is asked for the wanted characters it can show.
        let wanted: HashSet<char> = text.chars().collect();
        let mut reverse: HashMap<char, u32> = HashMap::new();
        for &ch in &wanted {
            if let Some(&code) = self.explicit_reverse.get(&ch) {
                keep(&mut reverse, ch, code);
            }
        }
        for range in &self.unicode.ranges {
            for &c in &wanted {
                if let Some(code) = range.first_code(c, |m| self.shows(m, c)) {
                    keep(&mut reverse, c, code);
                }
            }
        }
        let mut out = Vec::with_capacity(text.len() * self.code_len);
        let mut rest = text;
        while let Some(ch) = rest.chars().next() {
            // The font's own glyph for an Indic conjunct, half form or reph, as its producer drew
            // it: one character per glyph would draw क्ष as क ् ष (#2509). Text with no Indic character
            // never builds the index. The reph glyph only in visual order, and not for a dead RA.
            let reph = self.visual_order && dead_ra.binary_search(&(text.len() - rest.len())).is_err();
            let cluster = IndicClusters::may_start(ch)
                .then(|| self.clusters().find(rest, reph, self.cluster_ranges(), |code, text| self.draws_text(code, text)))
                .flatten();
            let (code, len) = match cluster {
                Some(found) => found,
                None => (*reverse.get(&ch)?, ch.len_utf8()),
            };
            out.extend_from_slice(self.written(code, &mut [0; 4]));
            rest = rest.get(len..).unwrap_or_default();
        }
        Some(out)
    }
}

/// Most UTF-16 units kept from one ToUnicode destination: the CMap format allows destinations of up
/// to 512 bytes, and every glyph a sequential range covers builds its text from the whole of one.
const MAX_DESTINATION_UNITS: usize = 256;

/// The UTF-16 code units of CMap hex bytes, at most [`MAX_DESTINATION_UNITS`] of them.
fn code_units(b: &[u8]) -> Vec<u16> {
    b.chunks(2).take(MAX_DESTINATION_UNITS).map(|c| u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)])).collect()
}

/// UTF-16BE (with surrogates) from CMap hex bytes.
fn utf16(b: &[u8]) -> String {
    String::from_utf16_lossy(&code_units(b))
}

/// The character `s` is made of, if it is exactly one.
fn only_char(s: &str) -> Option<char> {
    let mut chars = s.chars();
    let c = chars.next()?;
    chars.next().is_none().then_some(c)
}

/// The lazily built index of [`Metrics::clusters`]. It is derived from the font's other fields, so
/// two metrics are equal whether or not either has built it yet.
#[derive(Clone, Debug, Default)]
struct Clusters(std::sync::OnceLock<IndicClusters>);

impl PartialEq for Clusters {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// Keeps the lowest code found for `c`.
fn keep(reverse: &mut HashMap<char, u32>, c: char, code: u32) {
    reverse.entry(c).and_modify(|r| *r = (*r).min(code)).or_insert(code);
}

/// Spends `cost` of the budget; `false` when less is left.
fn spend(budget: &mut usize, cost: usize) -> bool {
    let Some(left) = budget.checked_sub(cost) else { return false };
    *budget = left;
    true
}

/// Adds an explicit mapping; `false` once the budget is spent.
fn add_explicit(out: &mut Unicode, budget: &mut usize, seq: &mut u32, code: u32, text: String) -> bool {
    if !spend(budget, 1) {
        return false;
    }
    *seq = seq.saturating_add(1);
    out.explicit.insert(code, (*seq, text));
    true
}

/// Adds a sequential range, which covers at least two codes and so costs two; `false` once the budget is spent.
fn add_range(out: &mut Unicode, budget: &mut usize, seq: &mut u32, lo: u32, hi: u32, units: Box<[u16]>) -> bool {
    if !spend(budget, 2) {
        return false;
    }
    *seq = seq.saturating_add(1);
    out.ranges.push(BfRange { lo, hi, seq: *seq, units });
    true
}

#[cfg(test)]
thread_local! {
    /// Code span records read by CID and width lookups, for the tests that keep a lookup logarithmic.
    static SPAN_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Counts one span record read (tests only).
#[inline]
fn count_span_reads() {
    #[cfg(test)]
    SPAN_READS.with(|c| c.set(c.get().saturating_add(1)));
}

/// Code spans `(lo, hi, value)` in declaration order, where the first-declared span covering a code
/// wins, indexed so that a lookup is one binary search.
#[derive(Clone, Debug, Default, PartialEq)]
struct Spans<T> {
    spans: Vec<(u32, u32, T)>,
    /// The span covering each stretch of codes; see [`stretches`].
    cover: Vec<(u64, Option<usize>)>,
}

impl<T> Spans<T> {
    fn new(spans: Vec<(u32, u32, T)>) -> Self {
        let bounds: Vec<(u32, u32)> = spans.iter().map(|s| (s.0, s.1)).collect();
        Spans { cover: stretches(&bounds, false), spans }
    }

    fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    /// The first-declared span covering `code`.
    fn find(&self, code: u32) -> Option<&(u32, u32, T)> {
        let step = self.cover.partition_point(|&(start, _)| {
            count_span_reads();
            start <= u64::from(code)
        });
        let &(_, record) = self.cover.get(step.checked_sub(1)?)?;
        self.spans.get(record?)
    }
}

/// For each stretch of codes, from its first code on, the latest-declared range covering it (`None`
/// where no range does), sorted by code; a lookup is one binary search over it.
fn cover_index(ranges: &[BfRange]) -> Vec<(u64, Option<usize>)> {
    let spans: Vec<(u32, u32)> = ranges.iter().map(|r| (r.lo, r.hi)).collect();
    stretches(&spans, true)
}

/// For each stretch of codes, from its first code on, the span `(lo, hi)` covering it (`None` where
/// none does), sorted by code: the latest-declared one when `later_wins`, else the first-declared.
/// At most `u32::MAX` spans are indexed.
fn stretches(spans: &[(u32, u32)], later_wins: bool) -> Vec<(u64, Option<usize>)> {
    // Heap keys, largest for the winning record; the mapping is its own inverse.
    let key = |record: u32| if later_wins { record } else { !record };
    // Openings (first code, record) and closings (one past the last code), each in code order. The cover
    // can only change at one of their codes, so the sweep visits those codes in order.
    let mut opens: Vec<(u32, u32)> = spans.iter().zip(0..u32::MAX).map(|(&(lo, _), i)| (lo, i)).collect();
    opens.sort_unstable();
    let mut closes: Vec<u64> = spans.iter().take(opens.len()).map(|&(_, hi)| u64::from(hi) + 1).collect();
    closes.sort_unstable();
    // Keys of the records that have opened and not yet closed; the top is the winning one.
    let mut open: BinaryHeap<u32> = BinaryHeap::new();
    let mut cover: Vec<(u64, Option<usize>)> = Vec::new();
    let (mut next_open, mut next_close) = (0, 0);
    loop {
        let p = match (opens.get(next_open), closes.get(next_close)) {
            (Some(&(lo, _)), Some(&end)) => u64::from(lo).min(end),
            (Some(&(lo, _)), None) => u64::from(lo),
            (None, Some(&end)) => end,
            (None, None) => break,
        };
        while let Some(&(lo, record)) = opens.get(next_open)
            && u64::from(lo) <= p
        {
            open.push(key(record));
            next_open += 1;
        }
        while closes.get(next_close).is_some_and(|&end| end <= p) {
            next_close += 1;
        }
        while open.peek().is_some_and(|&top| spans.get(key(top) as usize).is_none_or(|&(_, hi)| u64::from(hi) < p)) {
            open.pop();
        }
        let winner = open.peek().map(|&top| key(top) as usize);
        if cover.last().map(|&(_, w)| w) != Some(winner) {
            cover.push((p, winner));
        }
    }
    cover
}

/// One bit for each code below 65 536 in `codes`; empty when there is none.
/// Sized to the highest such code, so a font with a few low codes costs a few words, not 8 KB.
fn bit_set_below_64k(codes: impl Iterator<Item = u32>) -> Vec<u64> {
    let low: Vec<u32> = codes.filter(|&code| code < 0x1_0000).collect();
    let Some(&max) = low.iter().max() else { return Vec::new() };
    let mut bits = vec![0u64; max as usize / 64 + 1];
    for code in low {
        if let Some(word) = bits.get_mut(code as usize / 64) {
            *word |= 1u64 << (code % 64);
        }
    }
    bits
}

/// The latest-declared range covering each code below 65 536, read off the stretches of `cover`; empty
/// when no range covers such a code. The stretches are disjoint, so this takes at most 65 536 steps
/// however many ranges there are.
///
/// The table ends with the last covered code: a code past it has no covering range, and a font whose
/// ranges cover a few low codes costs that many entries, not a fixed 256 KB.
fn owners_below_64k(cover: &[(u64, Option<usize>)]) -> Vec<u32> {
    let stretch_end = |i: usize| cover.get(i + 1).map_or(0x1_0000, |&(next, _)| next.min(0x1_0000));
    let len = cover
        .iter()
        .enumerate()
        .filter(|&(_, &(start, winner))| winner.is_some() && start < 0x1_0000)
        .map(|(i, _)| stretch_end(i))
        .max()
        .unwrap_or(0);
    let mut owner = vec![u32::MAX; usize::try_from(len).unwrap_or(0)];
    for (i, &(start, winner)) in cover.iter().enumerate() {
        let Some(record) = winner else { continue };
        // Record indices are below MAX_CMAP_ENTRIES, which fits in a u32.
        let record = record as u32;
        for code in start..stretch_end(i) {
            if let Some(slot) = owner.get_mut(code as usize) {
                *slot = record;
            }
        }
    }
    owner
}

/// `bfchar`/`bfrange` entries of a ToUnicode CMap, at most [`MAX_CMAP_ENTRIES`] mappings of them.
fn parse_to_unicode(data: &[u8], out: &mut Unicode) {
    parse_to_unicode_within(data, out, MAX_CMAP_ENTRIES);
}

/// [`parse_to_unicode`] with `budget` explicit entries, so tests can use a small one.
fn parse_to_unicode_within(data: &[u8], out: &mut Unicode, mut budget: usize) {
    let mut seq = 0u32;
    let mut toks = Lexer::new(data);
    'scan: while let Some(t) = toks.next() {
        match t {
            Tok::Word(b"beginbfchar") => {
                while let Some([c, u]) = entry(&mut toks, b"endbfchar") {
                    if let (Tok::Hex(Some(c)), Tok::Hex(Some(u))) = (c, u) {
                        let added = add_explicit(out, &mut budget, &mut seq, be(&c), utf16(&u));
                        if !added {
                            break 'scan;
                        }
                    }
                }
            }
            Tok::Word(b"beginbfrange") => {
                while let Some([lo, hi, dst]) = entry(&mut toks, b"endbfrange") {
                    let (Tok::Hex(Some(lo)), Tok::Hex(Some(hi))) = (lo, hi) else { break };
                    let (lo, hi) = (be(&lo), be(&hi));
                    match dst {
                        // One destination per code, from `lo` up to `hi`.
                        Tok::Open => {
                            let mut code = (hi >= lo).then_some(lo);
                            for t in toks.by_ref() {
                                let Some(c) = code else {
                                    if t == Tok::Close {
                                        break;
                                    }
                                    continue;
                                };
                                match t {
                                    Tok::Close => break,
                                    Tok::Hex(Some(u)) => {
                                        let added = add_explicit(out, &mut budget, &mut seq, c, utf16(&u));
                                        if !added {
                                            break 'scan;
                                        }
                                    }
                                    // A bad entry still stands for its code.
                                    _ => {}
                                }
                                code = c.checked_add(1).filter(|c| *c <= hi);
                            }
                        }
                        Tok::Hex(Some(u)) if hi >= lo && hi - lo < 65536 => {
                            let added = if lo == hi {
                                add_explicit(out, &mut budget, &mut seq, lo, utf16(&u))
                            } else {
                                add_range(out, &mut budget, &mut seq, lo, hi, code_units(&u).into_boxed_slice())
                            };
                            if !added {
                                break 'scan;
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    out.cover = cover_index(&out.ranges);
    out.low = owners_below_64k(&out.cover);
    out.explicit_low = bit_set_below_64k(out.explicit.keys().copied());
}

/// A glyph name's text, by the Adobe Glyph List *algorithm* — the published naming rules, not
/// the AGL data table, which this crate does not hold.
///
/// A name is cut at its first `.`, because a suffix marks a variant of the same character rather
/// than a different one (`a.sc` is small-capital `a`, `one.oldstyle` is still `1`). What remains
/// is split on `_` into components, so a ligature name yields several characters (`f_i` is "fi").
/// Each component is read as an Annex D name, as `uniXXXX` with one or more four-hex-digit values,
/// or as `uXXXX` through `uXXXXXX`.
///
/// Returns `None` rather than a partial answer: a name is either fully understood or not, and half
/// a ligature would be worse than admitting we cannot read it.
pub fn glyph_text(name: &str) -> Option<String> {
    let stem = name.split('.').next().filter(|s| !s.is_empty())?;
    let mut out = String::new();
    for part in stem.split('_') {
        out.push_str(&glyph_component(part)?);
    }
    Some(out).filter(|s| !s.is_empty())
}

/// The three f-ligatures Annex D leaves out, by the names the glyph list specification gives them
/// and TeX's fonts draw them by through `/Differences` (`ff`, `ffi`, `ffl`: U+FB00, U+FB03, U+FB04),
/// beside the `fi` and `fl` the craft-libs table has.
fn f_ligature(name: &str) -> Option<char> {
    match name {
        "ff" => Some('\u{fb00}'),
        "ffi" => Some('\u{fb03}'),
        "ffl" => Some('\u{fb04}'),
        _ => None,
    }
}

/// One `_`-separated component of a glyph name.
fn glyph_component(part: &str) -> Option<String> {
    if let Some(ligature) = f_ligature(part) {
        return Some(ligature.to_string());
    }
    if let Ok(i) = crate::encodings::NAMES.binary_search_by(|(n, _)| (*n).cmp(part)) {
        return char::from_u32(crate::encodings::NAMES[i].1).map(String::from);
    }
    // `from_str_radix` accepts a leading `+` and lowercase digits, and the glyph list
    // specification's digits are uppercase only (`uni20ac` names nothing), so they are checked.
    let hexish = |h: &str| !h.is_empty() && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'));
    if let Some(hex) = part.strip_prefix("uni").filter(|h| h.len() >= 4 && h.len() % 4 == 0 && hexish(h)) {
        let mut s = String::new();
        for i in (0..hex.len()).step_by(4) {
            // A lone surrogate half is not a character; such a name is not usable text.
            s.push(char::from_u32(u32::from_str_radix(hex.get(i..i.saturating_add(4))?, 16).ok()?)?);
        }
        return Some(s);
    }
    let hex = part.strip_prefix('u').filter(|h| (4..=6).contains(&h.len()) && hexish(h))?;
    u32::from_str_radix(hex, 16).ok().and_then(char::from_u32).map(String::from)
}

/// The numbers a glyph name outside the glyph list may give its glyph: one to three letters, then
/// one to six digits, read in decimal and in hexadecimal (`G92`, `C174`), ignoring a `.` suffix.
fn glyph_name_numbers(name: &str) -> impl Iterator<Item = u32> + '_ {
    let stem = name.split('.').next().unwrap_or_default();
    (1..=3).flat_map(move |letters| {
        let digits = stem.get(..letters).zip(stem.get(letters..)).and_then(|(l, d)| {
            let ok = l.bytes().all(|b| b.is_ascii_alphabetic()) && (1..=6).contains(&d.len()) && d.bytes().all(|b| b.is_ascii_hexdigit());
            ok.then_some(d)
        });
        digits.into_iter().flat_map(|d| [10, 16].into_iter().filter_map(move |radix| u32::from_str_radix(d, radix).ok()))
    })
}

/// Text for the `/Differences` names [`glyph_text`] cannot read that only number their glyph
/// (`/G41` … `/GFF`, as the Windows PostScript driver names the fonts it converts). The renderer's
/// text layer reads them the same way only once craft-libs#3374 lands; until then this is the editor
/// and extraction alone.
///
/// Only when every such name in `unread` sits at the code it numbers, at 0x20 or above: a font
/// whose names count its glyphs (`/C1` at 1, `/C70` at 2) says nothing about characters. A code
/// then reads as its character in `named`, the base encoding the font names. With none named it
/// reads as its Latin-1 character, not Standard's, as the text layer does; a control, or a code
/// the named table leaves undefined, reads as nothing.
fn numbered_name_texts(unread: &[(u32, String)], named: Option<&[u32; 256]>) -> Vec<(u32, String)> {
    let numbered = || unread.iter().filter(|(code, name)| *code <= 0xFF && glyph_name_numbers(name).next().is_some());
    if !numbered().all(|(code, name)| *code >= 0x20 && glyph_name_numbers(name).any(|n| n == *code)) {
        return Vec::new();
    }
    numbered()
        .filter_map(|(code, _)| {
            let base = match named {
                Some(table) => table.get(usize::try_from(*code).ok()?).copied().filter(|u| *u != 0)?,
                None => *code,
            };
            let c = char::from_u32(base).filter(|c| !c.is_control())?;
            Some((*code, c.to_string()))
        })
        .collect()
}

/// [`glyph_text`] for names that stand for exactly one character.
pub fn glyph_unicode(name: &str) -> Option<char> {
    let mut chars = glyph_text(name)?.chars().collect::<Vec<_>>().into_iter();
    chars.next().filter(|_| chars.len() == 0)
}

/// What each code of an embedded TrueType font that isn't flagged non-symbolic and names no base
/// encoding shows, by the `post` table name of the glyph its `cmap` selects (the way the renderer
/// selects it: the code, then at 0xF000, 0xF100 and 0xF200). Such a font's codes need not be
/// Standard or WinAnsi: FrameMaker files distilled with Distiller 3 number them in the Macintosh
/// glyph order, 29 below ASCII, so `Solid` read as `6ROLG` and typing set the wrong glyphs (#3962).
/// Codes without a glyph, and fonts whose `post` table names no glyphs, are left out (the latter
/// to [`symbolic_mac_roman_texts`]). A code whose glyph has no name with a Unicode value reads
/// as WinAnsi, as the renderer reads it (vendored hayro-interpret patch (79)), so the editor and
/// extraction agree: `€` for code 0x80, which Standard leaves without a character.
fn symbolic_glyph_texts(doc: &Document, font: &Dict, reads: &mut Reads<'_>) -> Vec<(u32, String)> {
    use skrifa::GlyphId;
    use skrifa::raw::{FontData, FontRead as _, TableProvider as _, tables::cmap::PlatformId, tables::post::Post, types::Tag};
    let Some(descriptor) = dict(doc, font.get(b"FontDescriptor")) else { return Vec::new() };
    // Flag bit 6, Nonsymbolic (ISO 32000-2 Table 121).
    if descriptor_flags(doc, &descriptor) & 32 != 0 {
        return Vec::new();
    }
    let Some(object) = descriptor.get(b"FontFile2") else { return Vec::new() };
    let object = doc.resolve(object);
    let Object::Stream(stream) = object.as_ref() else { return Vec::new() };
    let Some(bytes) = reads.decode(stream, MAX_SFNT) else { return Vec::new() };
    let Ok(face) = skrifa::FontRef::from_index(&bytes, 0) else { return Vec::new() };
    let Ok(cmap) = face.cmap() else { return Vec::new() };
    // A `post` version written with its 16-bit halves swapped (`00 00 00 02` for 2.0, as ScanSoft
    // PDF Create! writes it) is read as the version it means, as the renderer reads it (#2946,
    // vendored hayro-interpret patch (49)); otherwise its names would be lost here alone.
    let repaired = face.table_data(Tag::new(b"post")).and_then(|data| match data.as_bytes() {
        [0, 0, 0, n @ 1..=3, rest @ ..] => Some([&[0, *n, 0, 0], rest].concat()),
        _ => None,
    });
    let post = match &repaired {
        Some(bytes) => Post::read(FontData::new(bytes)),
        None => face.post(),
    };
    let Ok(post) = post else { return Vec::new() };
    // A font that names no glyphs (no `post` table of version 1.0, or one of version 2.0 with an
    // empty name index) is left to `symbolic_mac_roman_texts` and the encoding's reading.
    let names_glyphs = match post.version() {
        skrifa::raw::types::Version16Dot16::VERSION_1_0 => true,
        skrifa::raw::types::Version16Dot16::VERSION_2_0 => post.glyph_name_index().is_some_and(|index| !index.is_empty()),
        _ => false,
    };
    if !names_glyphs {
        return Vec::new();
    }
    let custom = post_custom_names(&post);
    (0..=255u32)
        .filter_map(|code| {
            // The records in order, as the renderer's `map_code` reads a symbolic font: a Windows
            // symbol or Unicode cmap with the code and the code at 0xF000, 0xF100 and 0xF200, a
            // Macintosh or Unicode-platform one with the code alone; the first glyph found wins.
            let glyph = cmap.encoding_records().iter().find_map(|record| {
                let offsets: &[u32] = match (record.platform_id(), record.encoding_id()) {
                    (PlatformId::Windows, 0 | 1) => &[0, 0xF000, 0xF100, 0xF200],
                    (PlatformId::Macintosh | PlatformId::Unicode, 0) => &[0],
                    _ => return None,
                };
                let subtable = record.subtable(cmap.offset_data()).ok()?;
                offsets.iter().find_map(|o| subtable.map_codepoint(code + o).filter(|g| *g != GlyphId::NOTDEF))
            })?;
            let glyph = u16::try_from(glyph.to_u32()).ok()?;
            let winansi = || {
                let u = crate::encodings::WIN_ANSI.get(usize::try_from(code).ok()?).copied().filter(|u| *u != 0)?;
                char::from_u32(u).map(String::from)
            };
            let text = post_name(&post, &custom, glyph).filter(|n| uppercase_hex_forms(n)).and_then(glyph_text);
            Some((code, text.or_else(winansi)?))
        })
        .collect()
}

/// Whether the `uni` and `u` components of a glyph name spell their hex digits in uppercase, as
/// the glyph list specification's forms do (ISO 32000-2 §9.10.2): `uni1eae` names nothing, so
/// its glyph's code reads as WinAnsi, as the renderer reads it (vendored hayro-interpret patch
/// (79)). A component that is a list name (`a`, `ecircumflex`) is read as such whatever its case.
fn uppercase_hex_forms(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default();
    stem.split('_').all(|part| {
        // Outside the list, a component `glyph_text` reads is `u` or `uni` and hex digits, so a
        // lowercase `a` to `f` in it is a lowercase digit.
        f_ligature(part).is_some()
            || crate::encodings::NAMES.binary_search_by(|(n, _)| (*n).cmp(part)).is_ok()
            || !part.bytes().any(|b| matches!(b, b'a'..=b'f'))
    })
}

/// The names a version 2.0 `post` table spells out, in order, read once. `Post::glyph_name` walks
/// this data from its start for each glyph it is asked about, which over a font program of up to
/// 16 MiB, asked about 256 codes, is work an untrusted file can make large. Reading stops at the
/// first name that can't be read, as each lookup would.
fn post_custom_names<'a>(post: &skrifa::raw::tables::post::Post<'a>) -> Vec<&'a str> {
    post.string_data().map(|names| names.iter().map_while(|name| name.ok().map(|n| n.as_str())).collect()).unwrap_or_default()
}

/// `glyph`'s name in `post`, as `Post::glyph_name` gives it, with the table's own names from
/// [`post_custom_names`].
fn post_name<'a>(post: &skrifa::raw::tables::post::Post<'a>, custom: &[&'a str], glyph: u16) -> Option<&'a str> {
    use skrifa::raw::{tables::post::DEFAULT_GLYPH_NAMES, types::Version16Dot16};
    match post.version() {
        Version16Dot16::VERSION_1_0 => DEFAULT_GLYPH_NAMES.get(usize::from(glyph)).copied(),
        Version16Dot16::VERSION_2_0 => {
            let index = usize::from(post.glyph_name_index()?.get(usize::from(glyph))?.get());
            match index.checked_sub(DEFAULT_GLYPH_NAMES.len()) {
                None => DEFAULT_GLYPH_NAMES.get(index).copied(),
                Some(i) => custom.get(i).copied(),
            }
        }
        _ => None,
    }
}

/// The table of a Latin base encoding a simple font names.
fn named_base_table(name: Option<&[u8]>) -> Option<&'static [u32; 256]> {
    match name? {
        b"WinAnsiEncoding" => Some(&crate::encodings::WIN_ANSI),
        b"MacRomanEncoding" => Some(&crate::encodings::MAC_ROMAN),
        b"StandardEncoding" => Some(&crate::encodings::STANDARD),
        _ => None,
    }
}

/// Code → Unicode for a font: its ToUnicode CMap (for a composite font, also the name
/// `/Identity-H` or `/Identity-V`, read as code = Unicode), else (simple fonts) its encoding.
fn unicode_map(doc: &Document, font: &Dict, composite: bool, reads: &mut Reads<'_>) -> Unicode {
    let mut out = Unicode::default();
    if !composite {
        let enc = font.get(b"Encoding").map(|e| doc.resolve(e));
        let base_name = match enc.as_deref() {
            Some(Object::Name(n)) => Some(n.clone()),
            Some(Object::Dict(d)) => d.name(b"BaseEncoding").map(<[u8]>::to_vec),
            _ => None,
        };
        // Symbol and ZapfDingbats carry their own built-in encodings, which are not Latin
        // (ISO 32000-2 9.6.6.1): Symbol code 0x61 is `alpha`, not `a`. We do not hold those two
        // tables, so with no base encoding named they get no implicit mapping at all. Reporting
        // nothing is honest; reporting Latin letters silently corrupts text extraction, find,
        // copy and — because `redact` matches on this map — redaction.
        //
        // Deliberately keyed on the *name*, not on the `/FontDescriptor` symbolic flag. A great
        // many ordinary Latin TrueType subsets set that flag and still rely on a Latin encoding,
        // so suppressing on the flag would lose real text on a large share of real documents.
        // An explicitly named base encoding is a deliberate statement and is always honoured,
        // even on Symbol.
        let symbolic_builtin = matches!(
            font.name(b"BaseFont").map(|b| crate::Std14::from_base_font(&String::from_utf8_lossy(b))),
            Some(Some(crate::Std14::Symbol | crate::Std14::ZapfDingbats))
        );
        let named = named_base_table(base_name.as_deref());
        let table: Option<&[u32; 256]> = match base_name.as_deref() {
            _ if named.is_some() => named,
            // MacExpert is small caps, oldstyle figures and fractions, not Latin at these codes,
            // and we hold no table for it either.
            Some(b"MacExpertEncoding") => None,
            _ if symbolic_builtin => None,
            // Standard is the default for a simple font that names no base encoding.
            _ => Some(&crate::encodings::STANDARD),
        };
        for (code, u) in table.into_iter().flatten().enumerate() {
            if let Some(c) = char::from_u32(*u).filter(|_| *u != 0) {
                out.encoding.insert(code as u32, c.to_string());
            }
        }
        // A font named as Symbol or ZapfDingbats keeps reporting nothing: its names may be as
        // un-Latin as its codes (WordPerfect's WPTypographicSymbols calls its apostrophe `equal`).
        // A font whose `post` table names its glyphs reads by those names; one that names none
        // and keeps the Macintosh order reads as Mac OS Roman, over the WinAnsi fallback.
        if base_name.is_none() && !symbolic_builtin {
            out.encoding.extend(symbolic_glyph_texts(doc, font, reads));
            out.encoding.extend(symbolic_mac_roman_texts(doc, font, reads));
        }
        if let Some(Object::Dict(d)) = enc.as_deref()
            && let Some(diffs) = d.get(b"Differences").map(|x| doc.resolve(x)).and_then(|x| x.as_array().cloned())
        {
            let mut code = 0u32;
            // Keyed by code: a later entry for a code replaces an earlier one.
            let mut unread = std::collections::BTreeMap::new();
            for item in diffs {
                match &item {
                    // Out-of-range codes map nothing a simple font can show.
                    Object::Int(n) => code = u32::try_from((*n).max(0)).unwrap_or(u32::MAX),
                    Object::Name(n) => {
                        // A name we cannot read removes any inherited meaning for that code,
                        // rather than leaving the base encoding's letter standing in for it.
                        let name = String::from_utf8_lossy(n);
                        match glyph_text(&name) {
                            Some(t) => {
                                unread.remove(&code);
                                out.encoding.insert(code, t)
                            }
                            None => {
                                unread.insert(code, name.into_owned());
                                out.encoding.remove(&code)
                            }
                        };
                        out.differences.insert(code);
                        code = code.saturating_add(1);
                    }
                    _ => {}
                }
            }
            // Symbol and ZapfDingbats with no Latin base named stay unread, as above.
            let latin = named.is_some() || (!symbolic_builtin && base_name.as_deref() != Some(b"MacExpertEncoding".as_slice()));
            if latin && matches!(font.name(b"Subtype"), Some(b"Type1" | b"MMType1" | b"Type3")) {
                let unread: Vec<(u32, String)> = unread.into_iter().collect();
                let guesses = numbered_name_texts(&unread, named);
                out.guessed.extend(guesses.iter().map(|(code, _)| *code));
                out.encoding.extend(guesses);
            }
        }
    }
    match font.get(b"ToUnicode").map(|t| doc.resolve(t)).as_deref() {
        Some(Object::Stream(s)) => {
            // Reads resolves indirect parameters too, matching the redaction proof's text.
            if let Some(data) = reads.decode(s, MAX_CMAP_BYTES) {
                parse_to_unicode(&data, &mut out);
            }
        }
        // `/ToUnicode /Identity-H` is not a stream, as ISO 32000-2 §9.10.3 requires, but CAD
        // exporters (WSCAD among them) write it for composite fonts whose two-byte codes are the
        // UTF-16 code units. Acrobat shows them as code = Unicode, and so does the renderer's
        // text layer; without it the text could be seen but not edited or found. The same rule
        // (code = Unicode, no controls or lone surrogates) is in the vendored renderer,
        // `Type0Font::char_code_to_unicode` in vendor/hayro-interpret/src/font/cid.rs: keep both alike.
        Some(Object::Name(n)) if composite && matches!(n.as_slice(), b"Identity-H" | b"Identity-V") => {
            parse_to_unicode(&identity_to_unicode(), &mut out);
        }
        _ => {}
    }
    out
}

/// A ToUnicode CMap mapping each two-byte code to the same UTF-16 code unit, leaving out the
/// surrogates (which are not characters on their own) and the controls (C0, DEL and C1, as the
/// renderer's text layer does). No range crosses a last-byte boundary (§9.10.3).
fn identity_to_unicode() -> Vec<u8> {
    let mut ranges = vec![(0x20u32, 0x7Eu32), (0xA0, 0xFF)];
    ranges.extend((0x01u32..=0xFF).filter(|h| !(0xD8..=0xDF).contains(h)).map(|h| (h << 8, (h << 8) | 0xFF)));
    let mut cmap = String::from("1 begincodespacerange <0000> <FFFF> endcodespacerange\n");
    // At most 100 entries per section (§9.7.5.2 limits for CMap files).
    for chunk in ranges.chunks(100) {
        cmap.push_str(&format!("{} beginbfrange\n", chunk.len()));
        for (lo, hi) in chunk {
            cmap.push_str(&format!("<{lo:04X}> <{hi:04X}> <{lo:04X}>\n"));
        }
        cmap.push_str("endbfrange\n");
    }
    cmap.into_bytes()
}

/// What each code of an embedded TrueType font that isn't flagged non-symbolic, names no base
/// encoding and doesn't name its glyphs shows when two things say the code is Mac OS Roman: its
/// Macintosh Roman (1, 0) `cmap` subtable selects the glyph the code draws (ISO 32000-2 §9.6.5.4:
/// single bytes "look up the associated glyph descriptions" there, and a (3, 0) subtable maps "the
/// single-byte codes in the (1, 0) subtable" prepended with 0xF0), and the glyph sits where the
/// standard Macintosh glyph order (the 258 names of a version 1.0 `post` table) puts that Mac OS
/// Roman character. So code 0x88 drawn with glyph 106, `agrave`, is `à`, where Standard has
/// nothing and WinAnsi `ˆ`, while a Windows subset in the same order whose codes are WinAnsi (0x92
/// drawn with glyph 183, `quoteright`) keeps its reading. The glyph drawn is found the way the
/// renderer finds it: the Windows (3, 0) and (3, 1) subtables first, with the code and the code at
/// 0xF000, 0xF100 and 0xF200, then the Macintosh and Unicode-platform ones. The renderer's text
/// layer reads the same codes the same way (vendored hayro-interpret patch (101)).
fn symbolic_mac_roman_texts(doc: &Document, font: &Dict, reads: &mut Reads<'_>) -> Vec<(u32, String)> {
    use skrifa::GlyphId;
    use skrifa::raw::{TableProvider as _, tables::cmap::PlatformId, tables::post::DEFAULT_GLYPH_NAMES, types::Tag};
    let Some(descriptor) = dict(doc, font.get(b"FontDescriptor")) else { return Vec::new() };
    // Flag bit 6, Nonsymbolic (ISO 32000-2 Table 121).
    if descriptor_flags(doc, &descriptor) & 32 != 0 {
        return Vec::new();
    }
    let Some(object) = descriptor.get(b"FontFile2") else { return Vec::new() };
    let object = doc.resolve(object);
    let Object::Stream(stream) = object.as_ref() else { return Vec::new() };
    let Some(bytes) = reads.decode(stream, MAX_SFNT) else { return Vec::new() };
    let Ok(face) = skrifa::FontRef::from_index(&bytes, 0) else { return Vec::new() };
    // A CFF program in `/FontFile2` selects its glyphs by name, not through the `cmap`. A `post`
    // table of version 1.0 or 2.0 (also with its 16-bit halves swapped, as the renderer reads it)
    // names the glyphs, and a font that names them needn't keep the order: a Wingdings subset
    // draws code 0x83 with glyph 101, `Eacute` in the order, which it names `threesans`.
    let named = face
        .table_data(Tag::new(b"post"))
        .is_some_and(|data| matches!(data.as_bytes().get(..4), Some([0, 1, 0, 0] | [0, 2, 0, 0] | [0, 0, 0, 1] | [0, 0, 0, 2])));
    if face.cff().is_ok() || named {
        return Vec::new();
    }
    let Ok(cmap) = face.cmap() else { return Vec::new() };
    let records = cmap.encoding_records();
    let lookup = |code: u32, windows: bool| {
        records.iter().find_map(|record| {
            let offsets: &[u32] = match (record.platform_id(), record.encoding_id()) {
                (PlatformId::Windows, 0 | 1) if windows => &[0, 0xF000, 0xF100, 0xF200],
                (PlatformId::Macintosh | PlatformId::Unicode, 0) if !windows => &[0],
                _ => return None,
            };
            let subtable = record.subtable(cmap.offset_data()).ok()?;
            offsets.iter().find_map(|o| subtable.map_codepoint(code + o).filter(|g| *g != GlyphId::NOTDEF))
        })
    };
    (0..=255u32)
        .filter_map(|code| {
            let drawn = lookup(code, true).or_else(|| lookup(code, false))?;
            let mac = records.iter().find_map(|record| {
                (record.platform_id() == PlatformId::Macintosh && record.encoding_id() == 0)
                    .then(|| record.subtable(cmap.offset_data()).ok()?.map_codepoint(code))
                    .flatten()
            })?;
            if mac != drawn {
                return None;
            }
            let c = char::from_u32(*crate::encodings::MAC_ROMAN.get(usize::try_from(code).ok()?)?).filter(|c| *c != '\0')?;
            let standard = *DEFAULT_GLYPH_NAMES.get(usize::try_from(drawn.to_u32()).ok()?)?;
            // Mac OS Roman 0xCA reads as a space, for the reason WinAnsi 0xA0 does (`MAC_ROMAN`).
            let at_its_place = glyph_unicode(standard) == Some(c) || (code == 0xCA && standard == "nonbreakingspace");
            at_its_place.then(|| (code, c.to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod encoding_tests {
    use pdfcraft_cos::{Dict, Document, Object};

    use super::*;

    /// A simple Type 1 font, optionally symbolic-flagged and optionally with an `/Encoding`.
    fn simple(base: &str, flags: Option<i64>, enc: Option<Object>) -> (Document, Dict) {
        let doc = Document::new_empty();
        let mut d = Dict::new();
        d.set(b"Type".to_vec(), Object::name("Font"));
        d.set(b"Subtype".to_vec(), Object::name("Type1"));
        d.set(b"BaseFont".to_vec(), Object::name(base));
        if let Some(f) = flags {
            let mut desc = Dict::new();
            desc.set(b"Flags".to_vec(), Object::Int(f));
            d.set(b"FontDescriptor".to_vec(), Object::Dict(desc));
        }
        if let Some(e) = enc {
            d.set(b"Encoding".to_vec(), e);
        }
        (doc, d)
    }

    fn differences(items: Vec<Object>) -> Object {
        let mut enc = Dict::new();
        enc.set(b"Differences".to_vec(), Object::Array(items));
        Object::Dict(enc)
    }

    /// Names are found by binary search, so an entry out of order would be missed.
    #[test]
    fn the_glyph_name_table_is_sorted_and_has_no_duplicates() {
        assert!(crate::encodings::NAMES.windows(2).all(|w| w[0].0 < w[1].0));
    }

    /// The f-ligatures by their own names, as TeX's fonts give them: Annex D has `fi` and `fl`
    /// only, and `ff`, `ffi` and `ffl` used to read as nothing.
    #[test]
    fn every_f_ligature_reads_by_its_own_name() {
        assert_eq!(glyph_text("fi").as_deref(), Some("\u{fb01}"));
        assert_eq!(glyph_text("fl").as_deref(), Some("\u{fb02}"));
        assert_eq!(glyph_text("ff").as_deref(), Some("\u{fb00}"));
        assert_eq!(glyph_text("ffi").as_deref(), Some("\u{fb03}"));
        assert_eq!(glyph_text("ffl").as_deref(), Some("\u{fb04}"));
        assert_eq!(glyph_text("ff.sc").as_deref(), Some("\u{fb00}"));
    }

    /// The glyph list specification's hex forms: `uni` and groups of exactly four uppercase
    /// digits, `u` and four to six.
    /// An indirect Type 0 subtype still selects the descendant's CID widths and two-byte codes.
    #[test]
    fn indirect_type0_subtype_keeps_cid_metrics() {
        let (mut doc, mut font) = simple("Composite", None, Some(Object::name("Identity-H")));
        let subtype = doc.add(Object::name("Type0"));
        let mut descendant = Dict::new();
        descendant.set(b"DW".to_vec(), Object::Int(625));
        font.set(b"Subtype".to_vec(), Object::Ref(subtype));
        font.set(b"DescendantFonts".to_vec(), Object::Array(vec![Object::Dict(descendant)]));
        let metrics = Metrics::from_dict(&doc, &font);
        assert!(metrics.composite);
        assert_eq!(metrics.codes(&[0x01, 0x02]), [(0x0102, 2)]);
        assert_eq!(metrics.width(0x0102), 0.625);
    }

    /// An indirect Type 3 subtype is still read as Type 3, and other subtypes are not.
    #[test]
    fn indirect_type3_subtype_sets_the_type3_flag() {
        let (mut doc, mut font) = simple("Glyphs", None, None);
        assert!(!Metrics::from_dict(&doc, &font).type3);
        let subtype = doc.add(Object::name("Type3"));
        font.set(b"Subtype".to_vec(), Object::Ref(subtype));
        assert!(Metrics::from_dict(&doc, &font).type3);
    }

    #[test]
    fn glyph_names_take_uppercase_hex_in_whole_groups() {
        assert_eq!(glyph_text("uni20ac"), None, "the specification's hex digits are uppercase");
        assert_eq!(glyph_text("u1f600"), None);
        assert_eq!(glyph_text("uni65"), None, "`uni` takes groups of exactly four digits");
        assert_eq!(glyph_text("u65"), None, "`u` takes four to six digits");
        assert_eq!(glyph_text("u0010FFFF"), None);
        assert_eq!(glyph_text("uni0065").as_deref(), Some("e"));
        assert_eq!(glyph_text("u0065").as_deref(), Some("e"), "`u` and four digits");
        assert_eq!(glyph_text("u1F600").as_deref(), Some("\u{1f600}"), "`u` and five");
        assert_eq!(glyph_text("u10FFFF").as_deref(), Some("\u{10ffff}"), "`u` and six, the last code point");
    }

    #[test]
    fn glyph_names_follow_the_naming_algorithm() {
        // Annex D names and the two hex forms, as before.
        assert_eq!(glyph_text("quotedblleft").as_deref(), Some("\u{201c}"));
        assert_eq!(glyph_text("uni20AC").as_deref(), Some("\u{20ac}"));
        assert_eq!(glyph_text("u1F600").as_deref(), Some("\u{1f600}"));
        // A suffix marks a variant of the same character, so the stem still reads.
        assert_eq!(glyph_text("a.sc").as_deref(), Some("a"));
        assert_eq!(glyph_text("one.oldstyle").as_deref(), Some("1"));
        assert_eq!(glyph_text("A.alt017").as_deref(), Some("A"));
        // `_` joins components, so a ligature name is more than one character.
        assert_eq!(glyph_text("f_i").as_deref(), Some("fi"));
        assert_eq!(glyph_text("f_f_l").as_deref(), Some("ffl"));
        assert_eq!(glyph_text("a_uni0301").as_deref(), Some("a\u{301}"));
        // `uniXXXX` carries several values, so one name can be a whole cluster.
        assert_eq!(glyph_text("uni00660069").as_deref(), Some("fi"));
        assert_eq!(glyph_text("uni004100300041").as_deref(), Some("A0A"));
        // Both forms combine with a suffix.
        assert_eq!(glyph_text("uni00660069.alt").as_deref(), Some("fi"));

        // Not names: unknown, empty, a half-read ligature, bad hex, and the `+` that
        // `from_str_radix` would otherwise accept.
        assert_eq!(glyph_text("nonsense"), None);
        assert_eq!(glyph_text(""), None);
        assert_eq!(glyph_text(".notdef"), None);
        assert_eq!(glyph_text("f_nonsense"), None, "half a ligature is not an answer");
        assert_eq!(glyph_text("uni00"), None, "not a whole four-digit value");
        assert_eq!(glyph_text("uni0041004"), None);
        assert_eq!(glyph_text("uni+041"), None, "a sign is not a hex digit");
        assert_eq!(glyph_text("u+0041"), None);
        assert_eq!(glyph_text("uniD800"), None, "a lone surrogate half is not a character");
        // Glyph-index names carry no meaning, and must not be guessed at.
        assert_eq!(glyph_text("g3"), None);
        assert_eq!(glyph_text("index42"), None);

        // `glyph_unicode` is the single-character view of the same algorithm.
        assert_eq!(glyph_unicode("uni20AC"), Some('\u{20ac}'));
        assert_eq!(glyph_unicode("a.sc"), Some('a'));
        assert_eq!(glyph_unicode("f_i"), None, "a ligature is not one character");
    }

    #[test]
    fn numbered_glyph_names_under_mac_expert_read_as_nothing() {
        let mut enc = Dict::new();
        enc.set(b"BaseEncoding".to_vec(), Object::name("MacExpertEncoding"));
        enc.set(b"Differences".to_vec(), Object::Array(vec![Object::Int(0x41), Object::name("G41")]));
        let (doc, d) = simple("Expert", None, Some(Object::Dict(enc)));
        let m = Metrics::from_dict(&doc, &d);
        assert_eq!(m.text_of(0x41), None);
        assert!(!m.text_is_guess(0x41));
    }

    #[test]
    fn a_ligature_or_unreadable_name_in_differences_is_handled() {
        // A ligature name maps one code to two characters, so text extraction reads "fi".
        let (doc, d) = simple("Custom", None, Some(differences(vec![Object::Int(65), Object::name("f_i")])));
        let m = Metrics::from_dict(&doc, &d);
        assert_eq!(m.decode(b"A"), "fi");

        // An unreadable name must *remove* the base encoding's letter rather than leave it
        // standing in: code 65 is no longer "A", because the font says it is something else.
        let (doc, d) = simple("Custom", None, Some(differences(vec![Object::Int(65), Object::name("g7")])));
        let m = Metrics::from_dict(&doc, &d);
        assert_eq!(m.text_of(65), None);
        assert_eq!(m.text_of(66).as_deref(), Some("B"), "neighbouring codes keep their meaning");
    }

    /// The Windows PostScript driver names its converted fonts' glyphs `/G41` … `/GFF`, with no
    /// `/ToUnicode`: each reads as its code's character in the base encoding, as the renderer's
    /// text layer reads it, so the editor, find and redaction see the same text as copy does.
    #[test]
    fn numbered_glyph_names_at_their_own_codes_read_through_the_base_encoding() {
        let names = |base: Option<&str>, items: &[(i64, &str)]| {
            let mut enc = Dict::new();
            if let Some(b) = base {
                enc.set(b"BaseEncoding".to_vec(), Object::name(b));
            }
            let diffs = items.iter().flat_map(|(c, n)| [Object::Int(*c), Object::name(n)]).collect();
            enc.set(b"Differences".to_vec(), Object::Array(diffs));
            let (doc, d) = simple("MSTT31c5f0", None, Some(Object::Dict(enc)));
            Metrics::from_dict(&doc, &d)
        };
        let driver = [(0x41, "G41"), (0x92, "G92"), (0x96, "G96"), (0xE9, "GE9")];
        let m = names(Some("WinAnsiEncoding"), &driver);
        assert_eq!(m.decode(b"A\x92\x96\xe9"), "A\u{2019}\u{2013}\u{e9}");
        // The text is a reading of the names, which redaction must not rely on.
        assert!(m.text_is_guess(0x41) && m.text_is_guess(0x92));
        // The Standard base reads too, and so do the other font kinds that take the names.
        let m = names(Some("StandardEncoding"), &[(0x41, "G41")]);
        assert_eq!(m.text_of(0x41).as_deref(), Some("A"));
        for kind in ["MMType1", "Type3"] {
            let mut enc = Dict::new();
            enc.set(b"BaseEncoding".to_vec(), Object::name("WinAnsiEncoding"));
            enc.set(b"Differences".to_vec(), Object::Array(vec![Object::Int(0x92), Object::name("G92")]));
            let (doc, mut d) = simple("MSTT31c5f0", None, Some(Object::Dict(enc)));
            d.set(b"Subtype".to_vec(), Object::name(kind));
            assert_eq!(Metrics::from_dict(&doc, &d).text_of(0x92).as_deref(), Some("\u{2019}"), "{kind}");
        }
        let m = names(Some("MacRomanEncoding"), &[(0x8A, "G8A")]);
        assert_eq!(m.text_of(0x8A).as_deref(), Some("\u{e4}"));
        // With no base encoding named, Latin-1, whose 0x80-0x9F are controls and read as nothing.
        let m = names(None, &driver);
        assert_eq!(m.decode(b"A\x92\x96\xe9"), "A\u{e9}");
        // A name numbering another code makes every numbered name in the font a count, not a code.
        let m = names(Some("WinAnsiEncoding"), &[(0x41, "G41"), (0x42, "G01")]);
        assert_eq!((m.text_of(0x41), m.text_of(0x42)), (None, None));
        // So does one at a control code, as a glyph counter from 1 has.
        let m = names(Some("WinAnsiEncoding"), &[(0x01, "C1"), (0x41, "G41")]);
        assert_eq!(m.text_of(0x41), None);
        // A later entry for a code replaces an earlier numbered name there, whether it reads or not.
        let m = names(None, &[(0x41, "G41"), (0x41, "uni0042")]);
        assert_eq!(m.text_of(0x41).as_deref(), Some("B"));
        let m = names(Some("WinAnsiEncoding"), &[(0x41, "G41"), (0x41, "g7")]);
        assert_eq!(m.text_of(0x41), None);
        // A TrueType font's names are its `post` names, which the renderer doesn't read this way.
        let mut enc = Dict::new();
        enc.set(b"BaseEncoding".to_vec(), Object::name("WinAnsiEncoding"));
        enc.set(b"Differences".to_vec(), Object::Array(vec![Object::Int(0x92), Object::name("G92")]));
        let (doc, mut d) = simple("Arial", None, Some(Object::Dict(enc)));
        d.set(b"Subtype".to_vec(), Object::name("TrueType"));
        assert_eq!(Metrics::from_dict(&doc, &d).text_of(0x92), None);
        // A named table is the only source: a code it leaves undefined (Standard has no 0xA0) reads as nothing.
        let m = names(Some("StandardEncoding"), &[(0xA0, "GA0")]);
        assert_eq!(m.text_of(0xA0), None);
        // A reading of the names reads text but never writes it: the glyph may draw another character.
        let m = names(Some("WinAnsiEncoding"), &driver);
        assert_eq!(m.text_of(0x41).as_deref(), Some("A"));
        assert_eq!(m.encode("A"), None);
        // Symbol's codes aren't Latin, so its numbered names stay unread with no base named.
        let mut enc = Dict::new();
        enc.set(b"Differences".to_vec(), Object::Array(vec![Object::Int(0x61), Object::name("G61")]));
        let (doc, d) = simple("Symbol", None, Some(Object::Dict(enc)));
        assert_eq!(Metrics::from_dict(&doc, &d).text_of(0x61), None);
    }

    #[test]
    fn symbol_and_dingbats_are_not_read_as_latin() {
        // Symbol's built-in encoding puts `alpha` at 0x61. We hold no table for it, so the honest
        // answer is none at all -- never "a", which would corrupt find, copy and redaction.
        for base in ["Symbol", "ZapfDingbats", "ABCDEF+Symbol"] {
            let (doc, d) = simple(base, Some(4), None);
            let m = Metrics::from_dict(&doc, &d);
            assert_eq!(m.text_of(0x61), None, "{base} must not claim 'a'");
            assert_eq!(m.decode(b"abg"), "", "{base}");
        }

        // MacExpert is small caps and oldstyle figures at these codes, and we hold no table.
        let (doc, d) = simple("Times-Roman", None, Some(Object::name("MacExpertEncoding")));
        let m = Metrics::from_dict(&doc, &d);
        assert_eq!(m.text_of(0x61), None);

        // /Differences still applies on top of a built-in encoding we cannot read.
        let (doc, d) = simple("Symbol", Some(4), Some(differences(vec![Object::Int(0x61), Object::name("uni03B1")])));
        let m = Metrics::from_dict(&doc, &d);
        assert_eq!(m.text_of(0x61).as_deref(), Some("\u{3b1}"), "the font told us this one");
        assert_eq!(m.text_of(0x62), None, "and nothing about this one");
    }

    #[test]
    fn a_named_base_encoding_is_always_honoured() {
        // Naming an encoding is a deliberate statement, so it wins even on Symbol.
        for name in ["WinAnsiEncoding", "MacRomanEncoding", "StandardEncoding"] {
            let mut enc = Dict::new();
            enc.set(b"BaseEncoding".to_vec(), Object::name(name));
            let (doc, d) = simple("Symbol", Some(4), Some(Object::Dict(enc)));
            let m = Metrics::from_dict(&doc, &d);
            assert_eq!(m.text_of(0x61).as_deref(), Some("a"), "{name} was asked for by name");
        }
    }

    /// The Annex D.2 alias codes read, through the whole decode path, as the ink they draw.
    ///
    /// This is the map `redact` matches its patterns on (`unicode_map`), so a code that decodes
    /// to an invisible formatting character is a silent miss, not a cosmetic one: "well-known"
    /// written with the 0xAD byte matched no search and no redaction pattern.
    #[test]
    fn the_alias_codes_decode_as_ordinary_ink_and_encode_back_to_the_low_code() {
        let (doc, d) = simple("Helvetica", None, Some(Object::name("WinAnsiEncoding")));
        let m = Metrics::from_dict(&doc, &d);
        assert_eq!(m.decode(b"well\xadknown"), "well-known");
        assert_eq!(m.decode(b"a\xa0b"), "a b");
        assert_eq!(m.encode("well-known a b").as_deref(), Some(&b"well-known a b"[..]), "the low code is the one written");

        let (doc, d) = simple("Helvetica", None, Some(Object::name("MacRomanEncoding")));
        let m = Metrics::from_dict(&doc, &d);
        assert_eq!(m.decode(b"a\xcab"), "a b");
        assert_eq!(m.decode(b"a\xadb"), "a\u{2260}b", "MacRoman 0xAD is `notequal`, not a hyphen");
        assert_eq!(m.encode("a b").as_deref(), Some(&b"a b"[..]));

        // An explicit /Differences name still says what it says: this is a property of those
        // codes in those tables, not of the glyph names.
        let (doc, d) = simple("Helvetica", None, Some(differences(vec![Object::Int(0x41), Object::name("sfthyphen"), Object::name("nbspace")])));
        let m = Metrics::from_dict(&doc, &d);
        assert_eq!(m.decode(b"AB"), "\u{ad}\u{a0}");
    }

    /// Pins a deliberate restraint, so it is not "fixed" into a regression: a great many ordinary
    /// Latin TrueType subsets set the `/FontDescriptor` symbolic flag and still rely on a Latin
    /// encoding. Suppressing the implicit table on the flag would lose real text on a large share
    /// of real documents, so only Symbol and ZapfDingbats -- named, and unambiguous -- suppress it.
    #[test]
    fn the_symbolic_flag_alone_does_not_suppress_the_latin_default() {
        let (doc, d) = simple("SomeSubsetFont", Some(4), None);
        let m = Metrics::from_dict(&doc, &d);
        assert_eq!(m.text_of(0x61).as_deref(), Some("a"));
        assert_eq!(m.decode(b"abc"), "abc");
    }

    #[test]
    fn unusable_programs_still_spend_the_decode_budget() {
        // 128 resources naming one 1 MiB program that isn't a font: each decode is charged,
        // so an enumeration stops decoding once the shared budget is spent.
        let mut doc = Document::new_empty();
        let program = doc.add(pdfcraft_cos::Stream::flate(Dict::new(), &vec![0; 1 << 20]));
        let descriptor: Dict = [(b"FontFile2".to_vec(), Object::Ref(program))].into_iter().collect();
        let descriptor = doc.add(descriptor);
        let font: Dict = [(b"FontDescriptor".to_vec(), Object::Ref(descriptor))].into_iter().collect();
        let mut budget = DecodeBudget::new(64 << 20, 0);
        for _ in 0..128 {
            assert!(embedded_sfnt_within(&doc, &font, &mut budget).is_none());
        }
        assert_eq!(budget.remaining(), 0);
    }

    /// A simple TrueType font with Inter embedded as its program, WinAnsi-encoded.
    fn inter_font(doc: &mut Document) -> Dict {
        embedded_font(doc, crate::INTER_REGULAR)
    }

    /// A simple TrueType font with `program` embedded as its `FontFile2`, WinAnsi-encoded.
    fn embedded_font(doc: &mut Document, program: &[u8]) -> Dict {
        let program = doc.add(pdfcraft_cos::Stream::flate(Dict::new(), program));
        let mut descriptor = Dict::new();
        descriptor.set(b"FontFile2".to_vec(), Object::Ref(program));
        descriptor.set(b"Ascent".to_vec(), Object::Int(969));
        descriptor.set(b"Descent".to_vec(), Object::Int(-242));
        let descriptor = doc.add(descriptor);
        let mut font = Dict::new();
        font.set(b"Type".to_vec(), Object::name("Font"));
        font.set(b"Subtype".to_vec(), Object::name("TrueType"));
        font.set(b"BaseFont".to_vec(), Object::name("Inter"));
        font.set(b"Encoding".to_vec(), Object::name("WinAnsiEncoding"));
        font.set(b"FontDescriptor".to_vec(), Object::Ref(descriptor));
        font
    }

    #[test]
    fn glyph_ink_is_read_from_the_embedded_program() {
        let mut doc = Document::new_empty();
        let font = inter_font(&mut doc);
        let metrics = Metrics::from_dict(&doc, &font);
        let ink = GlyphInk::from_dict(&doc, &font, &metrics, &mut DecodeBudget::page()).expect("Inter's program is readable");
        let Ink::Box(e) = ink.ink(&metrics, u32::from(b'E')) else { panic!("E draws") };
        let Ink::Box(e_acute) = ink.ink(&metrics, 0xC9) else { panic!("É (WinAnsi 0xC9) draws") };
        // Capitals stop below 0.8 em; the accent on É rises above it, past the one-em box.
        assert!(e[1] > -0.01 && e[3] > 0.6 && e[3] < 0.8, "E spans {e:?}");
        assert!(e_acute[3] > 0.85, "É reaches {e_acute:?}");
        assert!(e[0] >= 0.0 && e[2] > e[0], "E sits right of its origin: {e:?}");
        assert_eq!(ink.ink(&metrics, u32::from(b' ')), Ink::Blank);
        assert_eq!(ink.ink(&metrics, 0x81), Ink::Unknown, "WinAnsi leaves 0x81 unassigned");
    }

    /// Inter as the program of a Type 0 font (Identity-H, so code = CID), its CIDs mapped to
    /// glyphs by `cid_to_gid`: a name (`/Identity`) or a stream object.
    fn inter_type0(doc: &mut Document, cid_to_gid: Object) -> Dict {
        let program = doc.add(pdfcraft_cos::Stream::flate(Dict::new(), crate::INTER_REGULAR));
        let mut descriptor = Dict::new();
        descriptor.set(b"FontFile2".to_vec(), Object::Ref(program));
        let descriptor = doc.add(descriptor);
        let mut cid_font = Dict::new();
        cid_font.set(b"Type".to_vec(), Object::name("Font"));
        cid_font.set(b"Subtype".to_vec(), Object::name("CIDFontType2"));
        cid_font.set(b"FontDescriptor".to_vec(), Object::Ref(descriptor));
        cid_font.set(b"CIDToGIDMap".to_vec(), cid_to_gid);
        let cid_font = doc.add(cid_font);
        let mut font = Dict::new();
        font.set(b"Type".to_vec(), Object::name("Font"));
        font.set(b"Subtype".to_vec(), Object::name("Type0"));
        font.set(b"Encoding".to_vec(), Object::name("Identity-H"));
        font.set(b"DescendantFonts".to_vec(), Object::Array(vec![Object::Ref(cid_font)]));
        font
    }

    #[test]
    fn type0_glyph_ink_goes_through_the_cid_to_gid_map() {
        use skrifa::MetadataProvider as _;
        let gid = skrifa::FontRef::new(crate::INTER_REGULAR).expect("Inter parses").charmap().map('E').expect("Inter has E").to_u32();
        let mut doc = Document::new_empty();
        let simple = inter_font(&mut doc);
        let simple_metrics = Metrics::from_dict(&doc, &simple);
        let e =
            GlyphInk::from_dict(&doc, &simple, &simple_metrics, &mut DecodeBudget::page()).expect("readable").ink(&simple_metrics, u32::from(b'E'));
        assert!(matches!(e, Ink::Box(_)), "{e:?}");

        // /Identity: CID = glyph id.
        let font = inter_type0(&mut doc, Object::name("Identity"));
        let metrics = Metrics::from_dict(&doc, &font);
        let ink = GlyphInk::from_dict(&doc, &font, &metrics, &mut DecodeBudget::page()).expect("readable");
        assert_eq!(ink.ink(&metrics, gid), e);

        // A /CIDToGIDMap stream: CID 1 is E; CID 5 is past the map's end.
        let hi = u8::try_from(gid >> 8).expect("glyph id fits two bytes");
        let lo = u8::try_from(gid & 0xFF).expect("low byte");
        let map = doc.add(pdfcraft_cos::Stream::flate(Dict::new(), &[0, 0, hi, lo]));
        let font = inter_type0(&mut doc, Object::Ref(map));
        let metrics = Metrics::from_dict(&doc, &font);
        let ink = GlyphInk::from_dict(&doc, &font, &metrics, &mut DecodeBudget::page()).expect("readable");
        assert_eq!(ink.ink(&metrics, 1), e);
        assert_eq!(ink.ink(&metrics, 5), Ink::Unknown);
        assert_eq!(ink.ink(&metrics, 0), Ink::Unknown, "CID 0 maps to .notdef");
    }

    #[test]
    fn glyph_ink_decodes_from_the_budget() {
        let mut doc = Document::new_empty();
        let font = inter_font(&mut doc);
        let metrics = Metrics::from_dict(&doc, &font);
        let mut spent = DecodeBudget::new(1 << 24, 8);
        assert!(GlyphInk::from_dict(&doc, &font, &metrics, &mut spent).is_some());
        assert!(spent.remaining() < 1 << 24, "the program was charged");
        assert!(GlyphInk::from_dict(&doc, &font, &metrics, &mut DecodeBudget::new(16, 8)).is_none(), "no allowance, no program read");
    }

    #[test]
    fn fonts_without_a_readable_program_have_no_glyph_ink() {
        let mut doc = Document::new_empty();
        let mut font = inter_font(&mut doc);
        font.set(b"Subtype".to_vec(), Object::name("Type1"));
        let descriptor = doc.add(Dict::new());
        font.set(b"FontDescriptor".to_vec(), Object::Ref(descriptor));
        let metrics = Metrics::from_dict(&doc, &font);
        assert!(GlyphInk::from_dict(&doc, &font, &metrics, &mut DecodeBudget::page()).is_none());
    }

    /// A program that isn't what the page shows says nothing about its ink: a glyphless OCR font
    /// has one shape for every character, and a Type 3 font draws its glyph descriptions.
    #[test]
    fn a_program_that_does_not_draw_the_text_gives_no_glyph_ink() {
        for (key, name) in [(b"BaseFont".as_slice(), "GlyphlessFont"), (b"Subtype".as_slice(), "Type3")] {
            let mut doc = Document::new_empty();
            let mut font = inter_font(&mut doc);
            font.set(key.to_vec(), Object::name(name));
            let metrics = Metrics::from_dict(&doc, &font);
            assert!(GlyphInk::from_dict(&doc, &font, &metrics, &mut DecodeBudget::page()).is_none(), "{name}");
        }
    }

    /// Inter with its cmap replaced by a Macintosh Roman one that has É at its Mac code 0x83 and,
    /// at 0xC9 (É in WinAnsi), a full stop.
    fn mac_roman_inter() -> Vec<u8> {
        use skrifa::MetadataProvider as _;
        let charmap = skrifa::FontRef::new(crate::INTER_REGULAR).expect("Inter parses").charmap();
        let gid = |c: char| u16::try_from(charmap.map(c).expect("Inter has it").to_u32()).expect("glyph id fits two bytes").to_be_bytes();
        let mut glyphs = [[0u8; 2]; 0x47];
        (glyphs[0], glyphs[0x46]) = (gid('É'), gid('.'));
        // One (1, 0) record, then a format 6 table of the codes 0x83 to 0xC9.
        let mut cmap = vec![0, 0, 0, 1, 0, 1, 0, 0, 0, 0, 0, 12, 0, 6, 0, 10 + 2 * 0x47, 0, 0, 0, 0x83, 0, 0x47];
        cmap.extend(glyphs.concat());
        let mut font = crate::INTER_REGULAR.to_vec();
        font.resize(font.len().next_multiple_of(4), 0);
        let place = [u32::try_from(font.len()).expect("small"), u32::try_from(cmap.len()).expect("small")].map(u32::to_be_bytes).concat();
        let record = 12 + 16 * font[12..].chunks(16).position(|r| r.starts_with(b"cmap")).expect("a cmap record");
        font[record + 8..record + 16].copy_from_slice(&place);
        font.extend(cmap);
        font
    }

    /// A non-symbolic font whose program has only a Mac Roman cmap: WinAnsi 0xC9 (É) is its code
    /// 0x83, and its code 0xC9 is another glyph, so the ink is the glyph the page shows.
    #[test]
    fn glyph_ink_looks_a_mac_roman_cmap_up_as_the_widths_do() {
        let mut doc = Document::new_empty();
        let mut font = embedded_font(&mut doc, &mac_roman_inter());
        let descriptor = doc.resolve(font.get(b"FontDescriptor").expect("set")).as_dict().cloned().map(|mut d| {
            d.set(b"Flags".to_vec(), Object::Int(32));
            d
        });
        let descriptor = doc.add(descriptor.expect("a dictionary"));
        font.set(b"FontDescriptor".to_vec(), Object::Ref(descriptor));
        let metrics = Metrics::from_dict(&doc, &font);
        let ink = GlyphInk::from_dict(&doc, &font, &metrics, &mut DecodeBudget::page()).expect("readable");
        let whole = inter_font(&mut doc);
        let whole_metrics = Metrics::from_dict(&doc, &whole);
        let whole_ink = GlyphInk::from_dict(&doc, &whole, &whole_metrics, &mut DecodeBudget::page()).expect("readable");
        assert!(matches!(ink.ink(&metrics, 0xC9), Ink::Box(_)));
        assert_eq!(ink.ink(&metrics, 0xC9), whole_ink.ink(&whole_metrics, 0xC9));
    }

    /// A script face whose letters lean: ink runs past the advance on both sides.
    const SCRIPT: &[u8] = include_bytes!("../../../assets/fonts/DancingScript.ttf");

    /// Each printable ASCII code of `program` that draws, as a simple font: the code, its ink box
    /// and its advance, both in em.
    fn ascii_ink(program: &'static [u8]) -> Vec<(char, [f64; 4], f64)> {
        use skrifa::{
            MetadataProvider as _,
            instance::{LocationRef, Size},
        };
        let mut doc = Document::new_empty();
        let font = embedded_font(&mut doc, program);
        let metrics = Metrics::from_dict(&doc, &font);
        let ink = GlyphInk::from_dict(&doc, &font, &metrics, &mut DecodeBudget::page()).expect("the program is readable");
        let face = skrifa::FontRef::new(program).expect("the fixture parses");
        let upem = f64::from(skrifa::raw::TableProvider::head(&face).expect("head").units_per_em());
        let advances = face.glyph_metrics(Size::unscaled(), LocationRef::default());
        (b'!'..=b'~')
            .filter_map(|code| {
                let gid = face.charmap().map(char::from(code))?;
                let advance = f64::from(advances.advance_width(gid)?) / upem;
                let Ink::Box(ink_box) = ink.ink(&metrics, u32::from(code)) else { return None };
                Some((char::from(code), ink_box, advance))
            })
            .collect()
    }

    #[test]
    fn ink_that_runs_past_the_advance_is_in_the_box() {
        // Italic overhang: the box is the outline's, not the advance's.
        let rows = ascii_ink(SCRIPT);
        let over: Vec<_> = rows.iter().filter(|(_, b, advance)| b[2] > advance + 0.01).map(|(c, ..)| *c).collect();
        assert!(!over.is_empty(), "no glyph of the script face overhangs its advance: {rows:?}");
        // Upright Inter: ink stays within a glyph's advance, so the overhang above is the font's.
        let upright = ascii_ink(crate::INTER_REGULAR);
        assert!(upright.iter().all(|(_, b, advance)| b[2] <= advance + 0.01), "Inter overhangs: {upright:?}");
    }

    #[test]
    fn a_negative_left_side_bearing_gives_a_box_left_of_the_origin() {
        let rows = ascii_ink(SCRIPT);
        let left: Vec<_> = rows.iter().filter(|(_, b, _)| b[0] < -0.01).map(|(c, ..)| *c).collect();
        assert!(!left.is_empty(), "no glyph of the script face starts left of its origin: {rows:?}");
    }

    #[test]
    fn a_broken_program_gives_no_ink() {
        // Bytes that are not a font, and a real font cut off inside its table directory: never a box.
        for bytes in [&b"this is not a font program"[..], &crate::INTER_REGULAR[..200], &[][..]] {
            let mut doc = Document::new_empty();
            let font = embedded_font(&mut doc, bytes);
            let metrics = Metrics::from_dict(&doc, &font);
            let ink = GlyphInk::from_dict(&doc, &font, &metrics, &mut DecodeBudget::page());
            assert!(ink.is_none_or(|i| matches!(i.ink(&metrics, u32::from(b'E')), Ink::Unknown)), "{} bytes gave a box", bytes.len());
        }
    }

    #[test]
    fn a_type3_font_has_no_glyph_ink() {
        let doc = Document::new_empty();
        let mut font = Dict::new();
        font.set(b"Type".to_vec(), Object::name("Font"));
        font.set(b"Subtype".to_vec(), Object::name("Type3"));
        font.set(b"FontBBox".to_vec(), Object::Array(vec![Object::Int(0), Object::Int(0), Object::Int(1000), Object::Int(1000)]));
        font.set(b"FontMatrix".to_vec(), Object::Array([0.001, 0.0, 0.0, 0.001, 0.0, 0.0].map(Object::Real).to_vec()));
        font.set(b"CharProcs".to_vec(), Object::Dict(Dict::new()));
        let metrics = Metrics::from_dict(&doc, &font);
        assert!(GlyphInk::from_dict(&doc, &font, &metrics, &mut DecodeBudget::page()).is_none());
    }
    #[test]
    fn named_glyphless_ocr_fonts_are_recognised_without_a_shared_gid_map() {
        for base in ["GlyphlessFont", "ABCDEF+Glyphless", "HiddenHorzOCR", "ABCDEF+HiddenVertOCR"] {
            let (doc, d) = simple(base, None, Some(Object::name("WinAnsiEncoding")));
            let m = Metrics::from_dict(&doc, &d);
            assert!(m.glyphless && is_glyphless(&doc, &d), "{base} must be marked glyphless by name alone");
            assert!(!m.has_glyph(b'A'.into()), "{base} must not claim visible glyph outlines");
            assert!(m.encode("A").is_none(), "{base} must not encode replacement text");
        }
    }
}

mod thai;
use thai::composite_glyph_maps;
pub use thai::{ExistingThaiRun, LegacyThaiFont, recovered_thai_map};
