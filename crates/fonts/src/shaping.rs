//! Arabic, Hebrew and Thai text shaping with the matching craft-fonts face and bounded glyph outlines.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use harfrust::{BufferClusterLevel, Direction, ShapeOptions, ShaperData, ShaperInstance, UnicodeBuffer, script};
use skrifa::instance::{Location, LocationRef, Size};
use skrifa::raw::TableProvider;
use skrifa::{FontRef, GlyphId, MetadataProvider};

use crate::{GlyphError, GlyphOutline};

/// One cluster of shaped text: the glyphs that show one character (a letter's body and
/// dots, say), or several characters for a ligature. Em units.
#[derive(Clone, Debug, PartialEq)]
pub struct ShapedCluster {
    /// Face that owns the glyph ids.
    pub script: ShapedScript,
    /// Glyph ids, each with its offset from the cluster's pen position (marks sit above or below).
    pub glyphs: Vec<(u32, [f64; 2])>,
    pub advance: f64,
    /// The characters it shows, in logical order.
    pub text: String,
}

/// The face owning a shaped glyph id. IDs from different faces must never share a cache key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShapedScript {
    Arabic,
    /// The Arabic face's bold instance (its `wght` axis at 700): the same glyph ids, other outlines.
    ArabicBold,
    Hebrew,
    Thai,
    /// Devanagari, with the craft-fonts `Deva` face.
    Devanagari,
    /// Cyrillic, Greek and the Latin letters outside WinAnsiEncoding, with the bundled Inter.
    Latin,
    /// Han and kana with the Japanese document face (BIZ UDPGothic), and Han with the Simplified
    /// Chinese one (Noto Sans CJK SC) for Chinese text ([`han_script`]).
    Japanese,
    Chinese,
    /// Hangul, with the craft-fonts `Kore` face (Nanum Gothic).
    Korean,
}

impl ShapedScript {
    pub fn font(self) -> Option<&'static crate::EmbeddedFace> {
        match self {
            Self::Arabic => crate::document_arabic_font(),
            Self::ArabicBold => crate::document_arabic_font().filter(|_| bold_instance().is_some()),
            Self::Hebrew => crate::document_hebrew_font(false),
            Self::Thai => crate::document_thai_font(),
            Self::Devanagari => crate::document_devanagari_font(),
            Self::Latin => crate::document_latin_fonts(false).into_iter().next(),
            Self::Japanese => crate::document_japanese_font_for_style(false, false),
            // The sans face (Noto Sans CJK SC) before a calligraphic one (LXGW WenKai).
            Self::Chinese => {
                let hans = || crate::CRAFT_FONTS.iter().filter(|f| f.has_script("Hans"));
                hans().find(|f| f.family.contains("Sans")).or_else(|| hans().find(|f| f.style == "Regular")).or_else(|| hans().next())
            }
            Self::Korean => crate::CRAFT_FONTS.iter().find(|f| f.has_script("Kore")),
        }
    }

    /// The script's name, for a face without a family of its own.
    pub fn name(self) -> &'static str {
        match self {
            Self::Arabic | Self::ArabicBold => "Arabic",
            Self::Hebrew => "Hebrew",
            Self::Thai => "Thai",
            Self::Devanagari => "Devanagari",
            Self::Latin => "Latin",
            Self::Japanese => "Japanese",
            Self::Chinese => "Chinese",
            Self::Korean => "Korean",
        }
    }
}

/// The face for Han characters in `text`: Japanese when the text has kana (or there is no
/// Chinese face), Chinese otherwise.
pub fn han_script(text: &str) -> ShapedScript {
    let kana = text.chars().any(|c| matches!(u32::from(c), 0x3040..=0x30FF | 0x31F0..=0x31FF | 0xFF66..=0xFF9F));
    if kana || ShapedScript::Chinese.font().is_none() { ShapedScript::Japanese } else { ShapedScript::Chinese }
}

/// Whether the face of `kind` has a glyph for `c` (false without the face).
pub fn script_has(kind: ShapedScript, c: char) -> bool {
    face(kind).is_some_and(|(font, _)| font.charmap().map(c).is_some())
}

/// Shape one directional run of `text` with the face of `kind`, clusters in drawing order.
pub fn shape(text: &str, rtl: bool, kind: ShapedScript) -> Result<Vec<ShapedCluster>, GlyphError> {
    shape_script(text, rtl, kind)
}

fn face(script: ShapedScript) -> Option<&'static (FontRef<'static>, ShaperData)> {
    // The bold instance is the regular face's program at another location. Set the shared cell
    // up from the regular face: asking for the bold one would initialise it from inside its own
    // initialiser (`bold_instance` reads this cell), which never returns.
    let script = if script == ShapedScript::ArabicBold { ShapedScript::Arabic } else { script };
    static FACE: OnceLock<Option<(FontRef<'static>, ShaperData)>> = OnceLock::new();
    static HEBREW: OnceLock<Option<(FontRef<'static>, ShaperData)>> = OnceLock::new();
    static THAI: OnceLock<Option<(FontRef<'static>, ShaperData)>> = OnceLock::new();
    static DEVANAGARI: OnceLock<Option<(FontRef<'static>, ShaperData)>> = OnceLock::new();
    static LATIN: OnceLock<Option<(FontRef<'static>, ShaperData)>> = OnceLock::new();
    static JAPANESE: OnceLock<Option<(FontRef<'static>, ShaperData)>> = OnceLock::new();
    static CHINESE: OnceLock<Option<(FontRef<'static>, ShaperData)>> = OnceLock::new();
    static KOREAN: OnceLock<Option<(FontRef<'static>, ShaperData)>> = OnceLock::new();
    let cache = match script {
        ShapedScript::Arabic | ShapedScript::ArabicBold => &FACE,
        ShapedScript::Hebrew => &HEBREW,
        ShapedScript::Thai => &THAI,
        ShapedScript::Devanagari => &DEVANAGARI,
        ShapedScript::Latin => &LATIN,
        ShapedScript::Japanese => &JAPANESE,
        ShapedScript::Chinese => &CHINESE,
        ShapedScript::Korean => &KOREAN,
    };
    cache
        .get_or_init(|| {
            let font = FontRef::new(script.font()?.bytes).ok()?;
            let data = ShaperData::new(&font);
            Some((font, data))
        })
        .as_ref()
}

/// The bold instance of the Arabic document face: its location and shaper instance at
/// `wght` 700. `None` without the face or when it has no weight axis (a static face).
fn bold_instance() -> Option<&'static (Location, ShaperInstance)> {
    static BOLD: OnceLock<Option<(Location, ShaperInstance)>> = OnceLock::new();
    BOLD.get_or_init(|| {
        let (font, _) = face(ShapedScript::Arabic)?;
        let axis = font.axes().iter().find(|axis| axis.tag() == skrifa::Tag::new(b"wght"))?;
        let weight = 700.0f32.clamp(axis.min_value(), axis.max_value());
        // A face whose weight axis cannot reach a heavier weight has no bold to offer.
        if weight <= axis.default_value() {
            return None;
        }
        let location = font.axes().location([("wght", weight)]);
        let instance = ShaperInstance::from_variations(font, [harfrust::Variation { tag: harfrust::Tag::new(b"wght"), value: weight }]);
        Some((location, instance))
    })
    .as_ref()
}

/// The variation location glyphs of `script` are measured and drawn at.
fn location(script: ShapedScript) -> Option<LocationRef<'static>> {
    match script {
        ShapedScript::ArabicBold => bold_instance().map(|(location, _)| LocationRef::from(location)),
        _ => Some(LocationRef::default()),
    }
}

/// Whether the Arabic document face can draw a true bold (a variable face with a weight axis).
pub fn arabic_bold_available() -> bool {
    bold_instance().is_some()
}

/// Whether the Arabic document face has a glyph for `c` (false without the face).
pub fn arabic_has(c: char) -> bool {
    face(ShapedScript::Arabic).is_some_and(|(font, _)| font.charmap().map(c).is_some())
}

/// Shape one directional run of `text` with the Arabic document face. The clusters come in
/// drawing order, left to right. [`GlyphError::NoFont`] without the face;
/// [`GlyphError::Missing`] when it lacks a character.
pub fn shape_arabic(text: &str, rtl: bool) -> Result<Vec<ShapedCluster>, GlyphError> {
    shape_script(text, rtl, ShapedScript::Arabic)
}

/// [`shape_arabic`] with the face's bold instance; [`GlyphError::NoFont`] when it has none.
pub fn shape_arabic_bold(text: &str, rtl: bool) -> Result<Vec<ShapedCluster>, GlyphError> {
    shape_script(text, rtl, ShapedScript::ArabicBold)
}

/// Whether the Hebrew document face has a glyph for `c` (false without the face).
pub fn hebrew_has(c: char) -> bool {
    face(ShapedScript::Hebrew).is_some_and(|(font, _)| font.charmap().map(c).is_some())
}

/// Shape one directional run of `text` with the Hebrew document face, clusters in drawing order.
/// Points (niqqud) and cantillation marks stay in their letter's cluster, positioned by the face.
pub fn shape_hebrew(text: &str, rtl: bool) -> Result<Vec<ShapedCluster>, GlyphError> {
    shape_script(text, rtl, ShapedScript::Hebrew)
}

pub fn thai_has(c: char) -> bool {
    face(ShapedScript::Thai).is_some_and(|(font, _)| font.charmap().map(c).is_some())
}

/// Shape Thai with grapheme clusters so Sara Am decomposition and stacked marks keep their
/// original Unicode text exactly once, including when wrapped or copied from the saved PDF.
pub fn shape_thai(text: &str) -> Result<Vec<ShapedCluster>, GlyphError> {
    shape_script(text, false, ShapedScript::Thai)
}

/// Whether the bundled Inter face has a glyph for `c`.
pub fn latin_has(c: char) -> bool {
    face(ShapedScript::Latin).is_some_and(|(font, _)| font.charmap().map(c).is_some_and(|g| g.to_u32() != 0))
}

/// Shape a left-to-right run of Latin, Greek or Cyrillic `text` with the bundled Inter face,
/// accents and other marks kept with their letter. [`GlyphError::Missing`] when the face lacks a
/// character.
pub fn shape_latin(text: &str) -> Result<Vec<ShapedCluster>, GlyphError> {
    shape_script(text, false, ShapedScript::Latin)
}

/// The scripts the bundled face's runs are shaped as.
#[derive(Clone, Copy, PartialEq)]
enum LatinRun {
    Latin,
    Greek,
    Cyrillic,
}

/// The script of a run for the bundled face: that of its first Greek or Cyrillic letter, else
/// Latin.
fn latin_run(text: &str) -> LatinRun {
    text.chars()
        .find_map(|c| match u32::from(c) {
            0x0370..=0x03FF | 0x1F00..=0x1FFF => Some(LatinRun::Greek),
            0x0400..=0x052F | 0x1C80..=0x1C8F | 0x2DE0..=0x2DFF | 0xA640..=0xA69F => Some(LatinRun::Cyrillic),
            _ => None,
        })
        .unwrap_or(LatinRun::Latin)
}

fn shape_script(text: &str, rtl: bool, kind: ShapedScript) -> Result<Vec<ShapedCluster>, GlyphError> {
    let (font, data) = face(kind).ok_or(GlyphError::NoFont)?;
    let instance = match kind {
        ShapedScript::ArabicBold => Some(&bold_instance().ok_or(GlyphError::NoFont)?.1),
        _ => None,
    };
    let shaper = data.shaper(font).instance(instance).build();
    let scale = 1.0 / f64::from(shaper.units_per_em().max(1));
    let mut buffer = UnicodeBuffer::new();
    buffer.push_str(text);
    buffer.set_direction(if rtl { Direction::RightToLeft } else { Direction::LeftToRight });
    match kind {
        ShapedScript::Arabic | ShapedScript::ArabicBold => buffer.set_script(script::ARABIC),
        ShapedScript::Hebrew => buffer.set_script(script::HEBREW),
        ShapedScript::Thai => buffer.set_script(script::THAI),
        ShapedScript::Devanagari => buffer.set_script(script::DEVANAGARI),
        ShapedScript::Korean => buffer.set_script(script::HANGUL),
        ShapedScript::Japanese | ShapedScript::Chinese => buffer.set_script(script::HAN),
        ShapedScript::Latin => buffer.set_script(match latin_run(text) {
            LatinRun::Greek => script::GREEK,
            LatinRun::Cyrillic => script::CYRILLIC,
            LatinRun::Latin => script::LATIN,
        }),
    }
    // Preserve the historical Arabic per-character mapping; other scripts' marks stay with their base.
    buffer.set_cluster_level(match kind {
        ShapedScript::Arabic | ShapedScript::ArabicBold => BufferClusterLevel::Characters,
        _ => BufferClusterLevel::MonotoneGraphemes,
    });
    let shaped = shaper.shape(buffer, ShapeOptions::new());
    // Clusters are byte offsets into `text`; a cluster shows the characters up to the next one.
    let mut starts: Vec<usize> = shaped.glyph_infos().iter().map(|g| g.cluster as usize).collect();
    starts.sort_unstable();
    starts.dedup();
    let mut out: Vec<(usize, ShapedCluster)> = Vec::new();
    for (info, pos) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
        if info.glyph_id == 0 {
            return Err(GlyphError::Missing);
        }
        let start = info.cluster as usize;
        // A cluster's glyphs are adjacent in the shaped run.
        let cluster = match out.last_mut() {
            Some((s, c)) if *s == start => c,
            _ => {
                let end = starts.get(starts.partition_point(|s| *s <= start)).copied().unwrap_or(text.len());
                let text = text.get(start..end).unwrap_or_default().to_string();
                out.push((start, ShapedCluster { script: kind, glyphs: Vec::new(), advance: 0.0, text }));
                // Just pushed.
                let Some((_, c)) = out.last_mut() else { continue };
                c
            }
        };
        let at = [cluster.advance + f64::from(pos.x_offset) * scale, f64::from(pos.y_offset) * scale];
        cluster.glyphs.push((info.glyph_id, at));
        cluster.advance += f64::from(pos.x_advance) * scale;
    }
    Ok(out.into_iter().map(|(_, c)| c).collect())
}

/// Glyph `id` of the Arabic document face, bounded like [`crate::japanese_glyph`]. Glyphs without
/// outlines (spaces) come back empty.
pub fn arabic_glyph(id: u32) -> Result<GlyphOutline, GlyphError> {
    shaped_glyph(ShapedScript::Arabic, id)
}

/// A bounded outline from the same face that produced the shaped glyph id.
pub fn shaped_glyph(script: ShapedScript, id: u32) -> Result<GlyphOutline, GlyphError> {
    let (font, _) = face(script).ok_or(GlyphError::NoFont)?;
    // Bold Arabic is the variable face's weight instance (`location`).
    glyph(font, id, location(script).ok_or(GlyphError::NoFont)?)
}

/// Glyph `id` of the face in `bytes`, bounded like [`shaped_glyph`]: for text shaped with
/// [`crate::source_shaping::shape`] in a face no [`ShapedScript`] names.
pub fn face_glyph(bytes: &[u8], id: u32) -> Result<GlyphOutline, GlyphError> {
    glyph(&FontRef::new(bytes).map_err(|_| GlyphError::NoFont)?, id, LocationRef::default())
}

fn glyph(font: &FontRef, id: u32, loc: LocationRef<'_>) -> Result<GlyphOutline, GlyphError> {
    if font.maxp().map_or(true, |m| id >= u32::from(m.num_glyphs())) {
        return Err(GlyphError::Missing);
    }
    let gid = GlyphId::new(id);
    let scale = 1.0 / font.metrics(Size::unscaled(), loc).units_per_em.max(1) as f64;
    let width = font.glyph_metrics(Size::unscaled(), loc).advance_width(gid).unwrap_or(0.0) as f64 * scale;
    // Marks have no advance; the widest ligatures (U+FDFD) span a few em.
    if !width.is_finite() || !(0.0..=8.0).contains(&width) {
        return Err(GlyphError::Missing);
    }
    if font.outline_glyphs().get(gid).is_none() {
        return Ok(GlyphOutline { contours: Vec::new(), width, bbox: [0.0, 0.0, width, 0.0] });
    }
    crate::script::bounded_outline_at(font, gid, width, loc)
}

/// A shaped glyph's ink bounds in em units, cached independently of flattened outlines so
/// measuring many wrap candidates never repeatedly walks the same glyph's curves.
pub fn shaped_bounds(script: ShapedScript, id: u32) -> Result<[f64; 4], GlyphError> {
    type BoundsCache = Mutex<HashMap<(ShapedScript, u32), [f64; 4]>>;
    static CACHE: OnceLock<BoundsCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(bounds) = cache.lock().ok().and_then(|cache| cache.get(&(script, id)).copied()) {
        return Ok(bounds);
    }
    let (font, _) = face(script).ok_or(GlyphError::NoFont)?;
    let loc = location(script).ok_or(GlyphError::NoFont)?;
    let em = f64::from(font.metrics(Size::unscaled(), loc).units_per_em.max(1));
    let bounds = match font.glyph_metrics(Size::unscaled(), loc).bounds(GlyphId::new(id)) {
        Some(bounds) => [bounds.x_min, bounds.y_min, bounds.x_max, bounds.y_max].map(|v| f64::from(v) / em),
        // Empty variable-font glyphs (space and joining controls) have no curve bounds.
        None => shaped_glyph(script, id)?.bbox,
    };
    if bounds.iter().any(|v| !v.is_finite() || v.abs() > 64.0) {
        return Err(GlyphError::TooComplex);
    }
    // A poisoned cache is dispensable; the measured bounds above remain usable.
    if let Ok(mut cache) = cache.lock()
        && cache.len() < 65_536
    {
        cache.insert((script, id), bounds);
    }
    Ok(bounds)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face_or_skip() -> bool {
        if crate::document_arabic_font().is_none() {
            eprintln!("skipping the Arabic shaping checks: built without a craft-fonts Arab face (set CRAFT_FONTS_DIR)");
            assert_eq!(shape_arabic("ب", true), Err(GlyphError::NoFont));
            assert_eq!(arabic_glyph(1).map(|_| ()), Err(GlyphError::NoFont));
            assert!(!arabic_has('ب'));
            return false;
        }
        true
    }

    #[test]
    fn letters_take_their_joining_forms() {
        if !face_or_skip() {
            return;
        }
        let ids =
            |s: &str| shape_arabic(s, true).unwrap().iter().flat_map(|c| c.glyphs.iter().map(|g| g.0)).collect::<std::collections::BTreeSet<_>>();
        let (isolated, joined) = (ids("ب"), ids("ببب"));
        // Initial, medial and final forms are glyphs the isolated letter doesn't use.
        assert!(joined.difference(&isolated).count() >= 2, "{isolated:?} {joined:?}");
        // One cluster per letter, however many glyphs the face draws it with (Noto Sans Arabic:
        // body and dots).
        let c = shape_arabic("ببب", true).unwrap();
        assert!(c.len() == 3 && c.iter().all(|c| c.text == "ب" && c.advance > 0.0 && !c.glyphs.is_empty()), "{c:?}");
    }

    #[test]
    fn right_to_left_runs_are_drawn_from_their_last_letter() {
        if !face_or_skip() {
            return;
        }
        let g = shape_arabic("سلام", true).unwrap();
        let drawn: String = g.iter().map(|g| g.text.as_str()).collect();
        assert_eq!(drawn.chars().rev().collect::<String>(), "سلام");
        assert!(shape_arabic("سلام", false).unwrap().iter().map(|g| g.text.as_str()).collect::<String>() == "سلام");
    }

    #[test]
    fn marks_keep_their_own_text_and_no_advance() {
        if !face_or_skip() {
            return;
        }
        let c = shape_arabic("بَ", true).unwrap();
        assert_eq!(c.len(), 2, "{c:?}");
        let mark = c.iter().find(|c| c.text == "\u{064E}").unwrap();
        assert_eq!(mark.advance, 0.0);
        let outline = arabic_glyph(mark.glyphs[0].0).unwrap();
        assert!(!outline.contours.is_empty() && outline.bbox[1] > 0.0, "the fatha sits above the baseline");
    }

    #[test]
    fn spaces_and_missing_characters() {
        if !face_or_skip() {
            return;
        }
        let space = shape_arabic(" ", true).unwrap();
        assert!(space[0].advance > 0.0);
        assert!(arabic_glyph(space[0].glyphs[0].0).unwrap().contours.is_empty());
        assert!(arabic_has('ب') && !arabic_has('日'));
        assert_eq!(shape_arabic("日", true), Err(GlyphError::Missing));
        assert_eq!(arabic_glyph(u32::MAX).map(|_| ()), Err(GlyphError::Missing));
        assert!(shape_arabic("", true).unwrap().is_empty());
    }
}

#[cfg(test)]
mod thai_tests {
    use super::*;

    #[test]
    fn thai_clusters_preserve_sara_am_and_stacked_marks() {
        if crate::document_thai_font().is_none() {
            assert_eq!(shape_thai("น้ำ"), Err(GlyphError::NoFont));
            assert!(!thai_has('ก'));
            return;
        }
        for text in ["น้ำ", "กิ่", "ผู้ใช้", "ปู่", "เก้า", "สวัสดีภาษาไทย", "๑๒๓", ""]
        {
            let clusters = shape_thai(text).unwrap();
            assert_eq!(clusters.iter().map(|c| c.text.as_str()).collect::<String>(), text);
            for c in clusters {
                assert_eq!(c.script, ShapedScript::Thai);
                assert!(c.advance.is_finite() && c.advance >= 0.0);
                for (id, pos) in c.glyphs {
                    assert!(pos.iter().all(|v| v.is_finite()));
                    shaped_glyph(c.script, id).unwrap();
                }
            }
        }
        let stacked = shape_thai("กิ่").unwrap();
        assert_eq!(stacked.len(), 1, "base, vowel and tone must wrap together");
        assert!(stacked[0].glyphs.len() >= 3);
        assert!(stacked[0].glyphs.iter().any(|(_, p)| p[0] != 0.0 || p[1] != 0.0));
        assert_eq!(shape_thai("日"), Err(GlyphError::Missing));
        assert_eq!(shaped_glyph(ShapedScript::Thai, u32::MAX).map(|_| ()), Err(GlyphError::Missing));
    }
}

#[cfg(test)]
mod hebrew_tests {
    use super::*;

    #[test]
    fn hebrew_runs_are_drawn_from_their_last_letter_with_points_on_their_letter() {
        if crate::document_hebrew_font(false).is_none() {
            eprintln!("skipping the Hebrew shaping checks: built without a craft-fonts Hebr face (set CRAFT_FONTS_DIR)");
            assert_eq!(shape_hebrew("ש", true), Err(GlyphError::NoFont));
            assert!(!hebrew_has('ש'));
            return;
        }
        let g = shape_hebrew("שלום", true).unwrap();
        assert!(g.iter().all(|c| c.script == ShapedScript::Hebrew && c.advance > 0.0 && !c.glyphs.is_empty()), "{g:?}");
        let drawn: String = g.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(drawn.chars().rev().collect::<String>(), "שלום");
        // A point (qamats) is one cluster with its letter, so copy and search get it once.
        let pointed = shape_hebrew("שָׁ", true).unwrap();
        assert_eq!(pointed.len(), 1, "{pointed:?}");
        assert_eq!(pointed[0].text, "שָׁ");
        assert!(pointed[0].glyphs.len() >= 2);
        for c in shape_hebrew("שָׁלוֹם 123", true).unwrap() {
            for (id, pos) in c.glyphs {
                assert!(pos.iter().all(|v| v.is_finite()));
                shaped_glyph(c.script, id).unwrap();
            }
        }
        assert!(hebrew_has('א') && hebrew_has('\u{05B8}') && !hebrew_has('日'));
        assert_eq!(shape_hebrew("日", true), Err(GlyphError::Missing));
        assert!(shape_hebrew("", true).unwrap().is_empty());
    }
}
