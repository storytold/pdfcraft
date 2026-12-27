use std::collections::{HashMap, HashSet};

use super::layout::latin_width;
use super::{AddedText, Dict, Document, EditError};
use crate::text::{Type3Fallback, Type3Glyph, fallback_face, type3_faces, type3_glyph, unique_font_name, write_type3_glyphs};

/// Han, kana, Hangul and their full-width punctuation; other scripts keep their shaping paths.
pub(super) fn is_cjk(ch: char) -> bool {
    matches!(u32::from(ch), 0x3000..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF) || is_hangul(ch)
}

/// Korean letters one glyph each can draw (#7675): precomposed syllables and the compatibility
/// jamo typed on their own (ㅋ, ㅠ). [`type3_faces`] gives text with them the Korean face. An
/// item keeps its text as typed, so conjoining jamo (U+1100–U+11FF), which only make a syllable
/// once composed, stay out and are refused.
fn is_hangul(ch: char) -> bool {
    matches!(u32::from(ch), 0xAC00..=0xD7A3 | 0x3131..=0x318E)
}

/// Whether PDF word spacing (`Tw`) widens `ch` in the Latin font: it applies to byte 32, which a
/// space and a tab are both written as.
pub(super) fn stretched(ch: char) -> bool {
    matches!(ch, ' ' | '\t')
}

fn missing(ch: char) -> EditError {
    EditError::Invalid(format!(
        "the bundled CJK fonts can't draw \"{ch}\" (U+{:04X}); use a build with a covering craft-fonts face \
         (Simplified Chinese needs a Hans face and Korean a Kore face in CRAFT_FONTS_DIR)",
        u32::from(ch)
    ))
}

/// One bounded set of outlines supplies validation, measurement and writing for the item.
#[derive(Default)]
pub(super) struct CjkText {
    face: Option<&'static pdfcraft_fonts::EmbeddedFace>,
    glyphs: Vec<Type3Glyph>,
    widths: HashMap<char, f64>,
}

type CjkRun<'a> = (&'a str, Vec<u8>, f64, usize);

#[cfg(test)]
thread_local! {
    /// Outline preparation must not repeat for every wrapped row.
    pub(crate) static CJK_PLAN_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl CjkText {
    pub(super) fn new(t: &AddedText) -> Result<Self, (EditError, char)> {
        let mut chars = Vec::new();
        let mut seen = HashSet::new();
        for ch in t.text.chars().filter(|ch| is_cjk(*ch)) {
            if seen.insert(ch) {
                // Bound retained outline data, as the existing Unicode text planner does.
                if chars.len() >= pdfcraft_fonts::MAX_PLAN_GLYPHS {
                    return Err((EditError::Invalid("too many distinct CJK glyphs; use a smaller text box".into()), ch));
                }
                chars.push(ch);
            }
        }
        let Some(&first) = chars.first() else { return Ok(Self::default()) };
        #[cfg(test)]
        CJK_PLAN_CALLS.with(|c| c.set(c.get().saturating_add(1)));
        // Without the Korean face, name the first Hangul letter, as a character no face has is named.
        if let Some(&hangul) = chars.iter().find(|ch| is_hangul(**ch))
            && pdfcraft_fonts::document_korean_font().is_none()
        {
            return Err((missing(hangul), hangul));
        }
        let text: String = chars.iter().collect();
        let (faces, script_first) = type3_faces(&text, t.family, t.bold).map_err(|e| (e, first))?;
        // As in Edit Text: Korean text keeps its face and takes a character it lacks (a Hanja,
        // a Simplified Chinese character) from the next face that has it; other text uses the
        // best face that has every character.
        let face =
            if script_first { faces.first().copied() } else { fallback_face(&faces, &chars, |face, ch| pdfcraft_fonts::face_has(face.bytes, ch)) }
                .ok_or_else(|| (missing(first), first))?;
        let others = if script_first { faces.get(1..).unwrap_or_default() } else { &[] };
        let mut glyphs = Vec::with_capacity(chars.len());
        let mut widths = HashMap::with_capacity(chars.len());
        for (i, ch) in chars.into_iter().enumerate() {
            let mut drawn = type3_glyph(face, ch).map_err(|e| (e, ch))?;
            for other in others {
                if drawn.is_some() {
                    break;
                }
                drawn = type3_glyph(other, ch).map_err(|e| (e, ch))?;
            }
            let (path, width) = drawn.ok_or_else(|| (missing(ch), ch))?;
            let code = u8::try_from(i % pdfcraft_fonts::MAX_TYPE3_GLYPHS + 1).map_err(|_| (crate::undrawable(ch), ch))?;
            widths.insert(ch, (width * 1000.0).round() / 1000.0);
            glyphs.push(Type3Glyph { code, ch, path, width });
        }
        Ok(Self { face: Some(face), glyphs, widths })
    }

    /// Whether the item's CJK outlines draw `ch`.
    pub(super) fn draws(&self, ch: char) -> bool {
        self.widths.contains_key(&ch)
    }

    /// `s` cut where it passes between characters these outlines draw (`true`) and the rest.
    pub(super) fn split<'a>(&self, s: &'a str) -> Vec<(bool, &'a str)> {
        let mut parts = Vec::new();
        let mut rest = s;
        while let Some(first) = rest.chars().next() {
            let drawn = self.draws(first);
            let end = rest.find(|ch| self.draws(ch) != drawn).unwrap_or(rest.len());
            let (part, after) = rest.split_at(end);
            parts.push((drawn, part));
            rest = after;
        }
        parts
    }

    pub(super) fn width(&self, t: &AddedText, s: &str) -> f64 {
        if self.widths.is_empty() {
            return latin_width(t, s);
        }
        let mut buf = [0; 4];
        s.chars()
            .map(|ch| self.widths.get(&ch).map_or_else(|| latin_width(t, ch.encode_utf8(&mut buf)), |width| width * t.size + t.char_spacing))
            .sum()
    }

    pub(super) fn register(&mut self, doc: &mut Document, taken: &Dict, fonts: &mut Dict) -> Option<Type3Fallback> {
        let face = self.face?;
        let mut reserved = taken.clone();
        for (key, value) in fonts.iter() {
            reserved.set(key.clone(), value.clone());
        }
        let mut written = write_type3_glyphs(doc, &mut reserved, face, false, std::mem::take(&mut self.glyphs), pdfcraft_fonts::MAX_TYPE3_GLYPHS);
        for name in &mut written.names {
            if let Some(font) = reserved.get(name.as_bytes()) {
                let font = font.clone();
                let owned = unique_font_name(&reserved, "PCCjk");
                reserved.set(owned.as_bytes().to_vec(), font.clone());
                fonts.set(owned.as_bytes().to_vec(), font);
                *name = owned;
            }
        }
        Some(written)
    }

    pub(super) fn runs<'a>(
        &self,
        t: &AddedText,
        text: &str,
        latin: &'a str,
        fallback: Option<&'a Type3Fallback>,
    ) -> Result<Vec<CjkRun<'a>>, EditError> {
        let mut runs: Vec<CjkRun<'_>> = Vec::new();
        let mut buf = [0; 4];
        for ch in text.chars() {
            let drawn = fallback.and_then(|f| f.codes.get(&ch).and_then(|(i, code)| f.names.get(*i).map(|name| (name.as_str(), *code))));
            let (name, code) = match drawn {
                Some(drawn) => drawn,
                None => (latin, if ch == '\t' { b' ' } else { pdfcraft_fonts::win_ansi_byte(ch).ok_or_else(|| crate::undrawable(ch))? }),
            };
            let width = self.width(t, ch.encode_utf8(&mut buf));
            match runs.last_mut() {
                Some((font, bytes, advance, spaces)) if *font == name => {
                    bytes.push(code);
                    *advance += width;
                    *spaces += usize::from(stretched(ch));
                }
                _ => runs.push((name, vec![code], width, usize::from(stretched(ch)))),
            }
        }
        Ok(runs)
    }
}
