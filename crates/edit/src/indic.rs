//! Visual and logical order for Indic scripts in Edit text (Devanagari, Bengali, Gurmukhi, Gujarati, Oriya, Tamil, Malayalam).
//!
//! Legacy PDF producers often output glyphs in *visual* display order when using fonts without
//! OpenType GSUB layout tables. In visual order, pre-base vowel signs (such as Devanagari short 'i'
//! `ि` U+093F) appear in the stream *before* the consonant cluster they modify, matching their visual
//! placement to the left of the glyph.
//!
//! Standard Unicode text is *logical* (typing order): the pre-base vowel sign follows the consonant
//! cluster. The editor presents and edits text in logical order. When a source font is flagged with
//! `visual_order`, [`to_logical`] converts extracted stream text to logical order for editing, and
//! [`to_visual`] converts logical edits back into the visual glyph sequence the font expects.
//!
//! A Unicode font shaped by the producer is drawn in visual order too: the shaper has already put
//! the pre-base vowel sign's glyph first and the reph's glyph after its syllable, and a ToUnicode
//! that maps each glyph to its own text reads back in that order. Such a font has no telling name,
//! so [`shows_visual_order`] finds it from the text itself (#2509).
//!
//! The reph (Devanagari and Gujarati RA + virama before a consonant) is drawn after its syllable:
//! after the consonant cluster and its vowel signs, before candrabindu, anusvara and visarga.

/// Whether `c` is an Indic consonant across covered scripts.
pub fn is_indic_consonant(c: char) -> bool {
    matches!(
        c,
        '\u{0915}'..='\u{0939}' | '\u{0958}'..='\u{095F}' | '\u{0978}'..='\u{097F}' // Devanagari
        | '\u{0995}'..='\u{09B9}' | '\u{09DC}'..='\u{09DF}' | '\u{09F0}'..='\u{09F1}' // Bengali / Assamese
        | '\u{0A15}'..='\u{0A39}' | '\u{0A59}'..='\u{0A5E}' // Gurmukhi
        | '\u{0A95}'..='\u{0AB9}' | '\u{0AF9}' // Gujarati
        | '\u{0B15}'..='\u{0B39}' | '\u{0B5C}'..='\u{0B5F}' | '\u{0B71}' // Oriya
        | '\u{0B95}'..='\u{0BB9}' // Tamil
        | '\u{0C15}'..='\u{0C39}' | '\u{0C58}'..='\u{0C5A}' // Telugu
        | '\u{0C95}'..='\u{0CB9}' | '\u{0CDE}' // Kannada
        | '\u{0D15}'..='\u{0D3A}' // Malayalam
    )
}

/// Whether `c` is an Indic nukta (diacritic dot modifying a consonant).
pub fn is_indic_nukta(c: char) -> bool {
    matches!(
        c,
        '\u{093C}' // Devanagari
        | '\u{09BC}' // Bengali
        | '\u{0A3C}' // Gurmukhi
        | '\u{0ABC}' // Gujarati
        | '\u{0B3C}' // Oriya
        | '\u{0CBC}' // Kannada
    )
}

/// Whether `c` is an Indic virama (halant / vowel killer).
pub fn is_indic_virama(c: char) -> bool {
    matches!(
        c,
        '\u{094D}' // Devanagari
        | '\u{09CD}' // Bengali
        | '\u{0A4D}' // Gurmukhi
        | '\u{0ACD}' // Gujarati
        | '\u{0B4D}' // Oriya
        | '\u{0BCD}' // Tamil
        | '\u{0C4D}' // Telugu
        | '\u{0CCD}' // Kannada
        | '\u{0D4D}' // Malayalam
    )
}

/// Whether `c` is an Indic pre-base vowel sign that appears visually to the left of its consonant.
pub fn is_indic_pre_base_vowel(c: char) -> bool {
    matches!(
        c,
        '\u{093F}' // Devanagari short I
        | '\u{09BF}' | '\u{09C7}' | '\u{09C8}' // Bengali short I, E, AI
        | '\u{0A3F}' // Gurmukhi short I
        | '\u{0ABF}' // Gujarati short I
        | '\u{0B3F}' // Oriya short I
        | '\u{0BC6}' | '\u{0BC7}' | '\u{0BC8}' // Tamil E, EE, AI
        | '\u{0D46}' | '\u{0D47}' | '\u{0D48}' // Malayalam E, EE, AI
    )
}

/// Modifiers that attach to an Indic vowel sign (such as candrabindu, anusvara, or visarga).
fn is_indic_vowel_modifier(c: char) -> bool {
    matches!(
        c,
        '\u{0900}'..='\u{0903}' // Devanagari candrabindu, anusvara, visarga
        | '\u{0981}'..='\u{0983}' // Bengali
        | '\u{0A01}'..='\u{0A03}' | '\u{0A70}'..='\u{0A71}' // Gurmukhi (including tippi, addak)
        | '\u{0A81}'..='\u{0A83}' // Gujarati
        | '\u{0B01}'..='\u{0B03}' // Oriya
        | '\u{0B82}' // Tamil (anusvara; U+0B83 aytham is a standalone letter)
        | '\u{0C00}'..='\u{0C04}' // Telugu
        | '\u{0C80}'..='\u{0C83}' // Kannada
        | '\u{0D00}'..='\u{0D01}' // Malayalam (non-spacing marks; anusvara/visarga U+0D02..U+0D03 are spacing marks that stay after the syllable)
    )
}

/// The character at `i`, if any.
fn at(chars: &[char], i: usize) -> Option<char> {
    chars.get(i).copied()
}

/// The end of the consonant cluster starting at `start` (consonants with their nuktas, joined by
/// viramas and optional ZWNJ/ZWJ); `start` itself when no consonant starts there.
fn cluster_end(chars: &[char], start: usize) -> usize {
    let mut end = start;
    while at(chars, end).is_some_and(is_indic_consonant) {
        end += 1;
        if at(chars, end).is_some_and(is_indic_nukta) {
            end += 1;
        }
        if at(chars, end).is_some_and(is_indic_virama) {
            end += 1;
            if at(chars, end).is_some_and(|c| matches!(c, '\u{200C}' | '\u{200D}')) {
                end += 1;
            }
            if at(chars, end).is_some_and(is_indic_consonant) {
                continue;
            }
        }
        break;
    }
    end
}

/// The end of the vowel-modifier run (candrabindu, anusvara, visarga) starting at `start`.
fn modifiers_end(chars: &[char], start: usize) -> usize {
    let mut end = start;
    while at(chars, end).is_some_and(is_indic_vowel_modifier) {
        end += 1;
    }
    end
}

/// Convert Indic text from visual glyph order (pre-base vowels before their consonant cluster,
/// reph after its syllable) to standard Unicode logical order.
pub fn to_logical(text: &str) -> String {
    reph_to_logical(&pre_base_to_logical(text))
}

/// Convert Indic text from standard Unicode logical order to visual display order for fonts
/// that expect pre-base vowels before their consonant cluster and the reph after its syllable.
pub fn to_visual(text: &str) -> String {
    to_visual_with_dead_ra(text).0
}

/// [`to_visual`], and where in it (byte offsets) each dead RA of typed `text` starts that is not a
/// reph: RA + virama that no consonant follows, as at the end of पुनर्. It stays in place, where it
/// looks like a reph drawn after its syllable (नर् and र्न are both drawn न र्), so only the typed
/// text tells which RA the font's reph glyph must not draw (#2509).
pub fn to_visual_with_dead_ra(text: &str) -> (String, Vec<usize>) {
    let typed: Vec<char> = text.chars().collect();
    let reph_order = reph_to_visual(&typed);
    // A moved reph ends its syllable, so it is no part of the next one's consonant cluster: in धर्मनि the
    // ि is drawn between र् and न. The order skips over the syllable there.
    let mut pre_base_order = Vec::with_capacity(typed.len());
    for syllables in reph_order.chunk_by(|&a, &b| b <= a + 1) {
        let drawn: Vec<char> = syllables.iter().filter_map(|&i| at(&typed, i)).collect();
        pre_base_order.extend(pre_base_to_visual(&drawn).into_iter().filter_map(|i| syllables.get(i).copied()));
    }
    let mut visual = String::with_capacity(text.len());
    let mut dead_ra = Vec::new();
    for i in pre_base_order {
        if reph_at(&typed, i) && !at(&typed, i + 2).is_some_and(is_indic_consonant) {
            dead_ra.push(visual.len());
        }
        visual.extend(at(&typed, i));
    }
    (visual, dead_ra)
}

/// Whether `text` can only be in visual order: a pre-base vowel sign before a consonant that
/// follows no consonant (a word never starts with one in typing order), or a reph followed by a
/// vowel sign (a vowel sign never follows a virama in typing order). A reph at the end of a word
/// is no evidence: धर्म drawn ध म र् looks like a word ending in a dead RA, such as पुनर्. Text in
/// typing order shows neither, so a font whose text does is drawn in visual order (#2509).
pub fn shows_visual_order(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    chars.iter().enumerate().any(|(i, &c)| {
        let after_consonant = i.checked_sub(1).and_then(|p| at(&chars, p)).is_some_and(|p| is_indic_consonant(p) || is_indic_nukta(p));
        let stranded_pre_base = is_indic_pre_base_vowel(c) && !after_consonant && {
            let v_end = modifiers_end(&chars, i + 1);
            cluster_end(&chars, v_end) > v_end
        };
        stranded_pre_base || (reph_at(&chars, i) && at(&chars, i + 2).is_some_and(is_indic_vowel_sign))
    })
}

/// Whether `c` is a dependent vowel sign, pre-base or not, of a script with a reph (Devanagari,
/// Gujarati).
fn is_indic_vowel_sign(c: char) -> bool {
    matches!(
        c,
        '\u{093A}'..='\u{093B}' | '\u{093E}'..='\u{094C}' | '\u{094E}'..='\u{094F}' | '\u{0955}'..='\u{0957}' | '\u{0962}'..='\u{0963}' // Devanagari
        | '\u{0ABE}'..='\u{0AC5}' | '\u{0AC7}'..='\u{0AC9}' | '\u{0ACB}'..='\u{0ACC}' | '\u{0AE2}'..='\u{0AE3}' // Gujarati
    )
}

/// Whether a RA and a virama start at `i` that are neither part of a conjunct (a virama, with
/// or without a ZWJ or ZWNJ after it, before the RA) nor an eyelash RA (a ZWJ or ZWNJ after the
/// virama): a reph, wherever it is drawn.
fn reph_at(chars: &[char], i: usize) -> bool {
    let joiner = |c: char| matches!(c, '\u{200C}' | '\u{200D}');
    let before = |back: usize| i.checked_sub(back).and_then(|p| at(chars, p));
    let joined_to_previous = before(1).is_some_and(is_indic_virama) || (before(1).is_some_and(joiner) && before(2).is_some_and(is_indic_virama));
    at(chars, i).is_some_and(|c| matches!(c, '\u{0930}' | '\u{0AB0}'))
        && at(chars, i + 1).is_some_and(is_indic_virama)
        && !at(chars, i + 2).is_some_and(joiner)
        && !joined_to_previous
}

/// Logical to visual: each reph moves after its consonant cluster and vowel signs (candrabindu,
/// anusvara and visarga stay after it). Gives the characters' indices in their new order.
fn reph_to_visual(chars: &[char]) -> Vec<usize> {
    let mut out = Vec::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        if reph_at(chars, i) && at(chars, i + 2).is_some_and(is_indic_consonant) {
            let mut end = cluster_end(chars, i + 2);
            while at(chars, end).is_some_and(is_indic_vowel_sign) {
                end += 1;
            }
            out.extend(i + 2..end);
            out.extend(i..i + 2);
            i = end;
            continue;
        }
        out.push(i);
        i += 1;
    }
    out
}

/// Visual to logical: each reph drawn after its syllable moves before that syllable's consonant
/// cluster. In visual order every reph follows its syllable, also when the next syllable starts
/// with a consonant (धर्मशाला is drawn ध म र् श ा ल ा). Runs after [`pre_base_to_logical`], so a
/// pre-base vowel sign already follows its cluster.
fn reph_to_logical(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<char> = Vec::with_capacity(chars.len());
    let mut i = 0;
    while let Some(ch) = at(&chars, i) {
        if reph_at(&chars, i)
            && let Some(start) = syllable_start(&out)
        {
            out.splice(start..start, chars.get(i..i + 2).unwrap_or_default().iter().copied());
            i += 2;
            continue;
        }
        out.push(ch);
        i += 1;
    }
    out.into_iter().collect()
}

/// Where the syllable that ends `chars` starts: back over its vowel signs and modifiers, then its
/// consonant cluster (consonants with their nuktas, joined by viramas and optional ZWNJ/ZWJ).
/// `None` when no consonant ends it.
fn syllable_start(chars: &[char]) -> Option<usize> {
    let mut k = chars.len();
    while k > 0 && at(chars, k - 1).is_some_and(|c| is_indic_vowel_sign(c) || is_indic_vowel_modifier(c)) {
        k -= 1;
    }
    let mut found = None;
    loop {
        let mut j = k;
        if j > 0 && at(chars, j - 1).is_some_and(is_indic_nukta) {
            j -= 1;
        }
        if !(j > 0 && at(chars, j - 1).is_some_and(is_indic_consonant)) {
            break;
        }
        j -= 1;
        found = Some(j);
        // Joined to the consonant before it by a virama (and a ZWNJ or ZWJ)?
        let mut before = j;
        if before > 0 && at(chars, before - 1).is_some_and(|c| matches!(c, '\u{200C}' | '\u{200D}')) {
            before -= 1;
        }
        if before > 1 && at(chars, before - 1).is_some_and(is_indic_virama) {
            k = before - 1;
            continue;
        }
        break;
    }
    found
}

/// Visual to logical for pre-base vowel signs only (see [`to_logical`]).
fn pre_base_to_logical(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<char> = Vec::with_capacity(chars.len());
    let mut i = 0;
    while let Some(ch) = at(&chars, i) {
        if is_indic_pre_base_vowel(ch) {
            let v_end = modifiers_end(&chars, i + 1);
            let c_end = cluster_end(&chars, v_end);
            if c_end > v_end {
                out.extend_from_slice(chars.get(v_end..c_end).unwrap_or_default());
                out.extend_from_slice(chars.get(i..v_end).unwrap_or_default());
                i = c_end;
                continue;
            }
        }
        out.push(ch);
        i += 1;
    }
    out.into_iter().collect()
}

/// Logical to visual for pre-base vowel signs only (see [`to_visual`]), as indices like
/// [`reph_to_visual`].
fn pre_base_to_visual(chars: &[char]) -> Vec<usize> {
    let mut out = Vec::with_capacity(chars.len());
    let mut i = 0;
    while let Some(ch) = at(chars, i) {
        if is_indic_consonant(ch) {
            let c_end = cluster_end(chars, i);
            if at(chars, c_end).is_some_and(is_indic_pre_base_vowel) {
                let v_end = modifiers_end(chars, c_end + 1);
                out.extend(c_end..v_end);
                out.extend(i..c_end);
                i = v_end;
            } else {
                out.extend(i..c_end);
                i = c_end;
            }
            continue;
        }
        out.push(i);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_words_roundtrip() {
        // किताब (kitab): k + i + t + aa + b
        let visual = "\u{093F}\u{0915}\u{0924}\u{093E}\u{092C}";
        let logical = "\u{0915}\u{093F}\u{0924}\u{093E}\u{092C}";
        assert_eq!(to_logical(visual), logical);
        assert_eq!(to_visual(logical), visual);

        // दिन (din): d + i + n
        let visual_din = "\u{093F}\u{0926}\u{0928}";
        let logical_din = "\u{0926}\u{093F}\u{0928}";
        assert_eq!(to_logical(visual_din), logical_din);
        assert_eq!(to_visual(logical_din), visual_din);
    }

    #[test]
    fn decomposed_nukta_with_pre_base_vowel() {
        // Decomposed ड़ि: DDA (U+0921) + NUKTA (U+093C) + Short I (U+093F)
        let logical = "\u{0921}\u{093C}\u{093F}";
        let visual = "\u{093F}\u{0921}\u{093C}";
        assert_eq!(to_logical(visual), logical);
        assert_eq!(to_visual(logical), visual);

        // Decomposed ढ़ि: DDHA (U+0922) + NUKTA (U+093C) + Short I (U+093F)
        let logical_ddhi = "\u{0922}\u{093C}\u{093F}";
        let visual_ddhi = "\u{093F}\u{0922}\u{093C}";
        assert_eq!(to_logical(visual_ddhi), logical_ddhi);
        assert_eq!(to_visual(logical_ddhi), visual_ddhi);
    }

    #[test]
    fn precomposed_nukta_with_pre_base_vowel() {
        // Precomposed ड़ि (U+095C + U+093F)
        let logical = "\u{095C}\u{093F}";
        let visual = "\u{093F}\u{095C}";
        assert_eq!(to_logical(visual), logical);
        assert_eq!(to_visual(logical), visual);
    }

    #[test]
    fn full_words_with_nukta_and_pre_base_vowel() {
        // बढ़िया (badhiya): ba + ddha + nukta + short_i + ya + aa
        let logical = "\u{092C}\u{0922}\u{093C}\u{093F}\u{092F}\u{093E}";
        let visual = "\u{092C}\u{093F}\u{0922}\u{093C}\u{092F}\u{093E}";
        assert_eq!(to_logical(visual), logical);
        assert_eq!(to_visual(logical), visual);

        // खिड़की (khirki): kha + short_i + dda + nukta + ka + long_ii
        let logical_khirki = "\u{0916}\u{093F}\u{0921}\u{093C}\u{0915}\u{0940}";
        let visual_khirki = "\u{093F}\u{0916}\u{0921}\u{093C}\u{0915}\u{0940}";
        assert_eq!(to_logical(visual_khirki), logical_khirki);
        assert_eq!(to_visual(logical_khirki), visual_khirki);
    }

    #[test]
    fn complex_conjuncts_with_pre_base_vowel() {
        // स्थिति (sthiti): sa + virama + tha + short_i + ta + short_i
        let logical = "\u{0938}\u{094D}\u{0925}\u{093F}\u{0924}\u{093F}";
        let visual = "\u{093F}\u{0938}\u{094D}\u{0925}\u{093F}\u{0924}";
        assert_eq!(to_logical(visual), logical);
        assert_eq!(to_visual(logical), visual);
    }

    #[test]
    fn other_indic_scripts_pre_base_vowels() {
        // Bengali কি (ki): KA (U+0995) + I (U+09BF)
        let b_logical = "\u{0995}\u{09BF}";
        let b_visual = "\u{09BF}\u{0995}";
        assert_eq!(to_logical(b_visual), b_logical);
        assert_eq!(to_visual(b_logical), b_visual);

        // Gurmukhi ਕਿ (ki): KA (U+0A15) + I (U+0A3F)
        let g_logical = "\u{0A15}\u{0A3F}";
        let g_visual = "\u{0A3F}\u{0A15}";
        assert_eq!(to_logical(g_visual), g_logical);
        assert_eq!(to_visual(g_logical), g_visual);
    }

    #[test]
    fn non_indic_text_is_untouched() {
        for s in ["", "Hello world!", "PDF 123", "日本語テキスト", "123.45"] {
            assert_eq!(to_logical(s), s);
            assert_eq!(to_visual(s), s);
        }
    }

    #[test]
    fn gurmukhi_tippi_addak_and_southern_vowel_modifiers_reorder_with_pre_base_vowel() {
        // Gurmukhi ਸਿੰਘ (Singh): SA (U+0A38) + I (U+0A3F) + TIPPI (U+0A70) + GHA (U+0A18)
        let singh_logical = "\u{0A38}\u{0A3F}\u{0A70}\u{0A18}";
        let singh_visual = "\u{0A3F}\u{0A70}\u{0A38}\u{0A18}";
        assert_eq!(to_logical(singh_visual), singh_logical);
        assert_eq!(to_visual(singh_logical), singh_visual);

        // Gurmukhi ਇੱਕ / ਸਿੱਖ with Addak (U+0A71): SA (U+0A38) + I (U+0A3F) + ADDAK (U+0A71) + KHA (U+0A16)
        let sikh_logical = "\u{0A38}\u{0A3F}\u{0A71}\u{0A16}";
        let sikh_visual = "\u{0A3F}\u{0A71}\u{0A38}\u{0A16}";
        assert_eq!(to_logical(sikh_visual), sikh_logical);
        assert_eq!(to_visual(sikh_logical), sikh_visual);

        // Tamil and Malayalam pre-base vowel with vowel modifier (U+0B82, U+0D01)
        let tamil_logical = "\u{0B95}\u{0BC6}\u{0B82}";
        let tamil_visual = "\u{0BC6}\u{0B82}\u{0B95}";
        assert_eq!(to_logical(tamil_visual), tamil_logical);
        assert_eq!(to_visual(tamil_logical), tamil_visual);

        let malayalam_logical = "\u{0D15}\u{0D46}\u{0D01}";
        let malayalam_visual = "\u{0D46}\u{0D01}\u{0D15}";
        assert_eq!(to_logical(malayalam_visual), malayalam_logical);
        assert_eq!(to_visual(malayalam_logical), malayalam_visual);

        // Malayalam anusvara (U+0D02) is a spacing mark that stays after the consonant
        let malayalam_anusvara_logical = "\u{0D15}\u{0D46}\u{0D02}";
        let malayalam_anusvara_visual = "\u{0D46}\u{0D15}\u{0D02}";
        assert_eq!(to_logical(malayalam_anusvara_visual), malayalam_anusvara_logical);
        assert_eq!(to_visual(malayalam_anusvara_logical), malayalam_anusvara_visual);

        // Devanagari inverted candrabindu (U+0900)
        let dev_logical = "\u{0915}\u{093F}\u{0900}";
        let dev_visual = "\u{093F}\u{0900}\u{0915}";
        assert_eq!(to_logical(dev_visual), dev_logical);
        assert_eq!(to_visual(dev_logical), dev_visual);

        // Telugu (U+0C00..=U+0C04) and Kannada (U+0C80..=U+0C83) vowel modifiers
        for m in ['\u{0C00}', '\u{0C01}', '\u{0C04}'] {
            let logical = format!("\u{0C15}\u{0BC6}{m}");
            let visual = format!("\u{0BC6}{m}\u{0C15}");
            assert_eq!(to_logical(&visual), logical);
            assert_eq!(to_visual(&logical), visual);
        }
        for m in ['\u{0C80}', '\u{0C81}', '\u{0C83}'] {
            let logical = format!("\u{0C95}\u{0BC6}{m}");
            let visual = format!("\u{0BC6}{m}\u{0C95}");
            assert_eq!(to_logical(&visual), logical);
            assert_eq!(to_visual(&logical), visual);
        }
    }

    #[test]
    fn assamese_oriya_gujarati_consonants_and_kannada_nukta_are_recognized() {
        // Assamese ৰি (ri) and ৱি (wi): U+09F0 / U+09F1 + U+09BF
        for cons in ['\u{09F0}', '\u{09F1}'] {
            let logical = format!("{cons}\u{09BF}");
            let visual = format!("\u{09BF}{cons}");
            assert_eq!(to_logical(&visual), logical);
            assert_eq!(to_visual(&logical), visual);
        }

        // Oriya ୱି (wi): U+0B71 + U+0B3F, Gujarati ૹિ (zhi): U+0AF9 + U+0ABF
        assert_eq!(to_logical("\u{0B3F}\u{0B71}"), "\u{0B71}\u{0B3F}");
        assert_eq!(to_visual("\u{0B71}\u{0B3F}"), "\u{0B3F}\u{0B71}");
        assert_eq!(to_logical("\u{0ABF}\u{0AF9}"), "\u{0AF9}\u{0ABF}");
        assert_eq!(to_visual("\u{0AF9}\u{0ABF}"), "\u{0ABF}\u{0AF9}");

        // Kannada consonant (U+0C95) + nukta (U+0CBC) + pre-base vowel reorders as one cluster
        assert!(is_indic_nukta('\u{0CBC}'));
        let kn_logical = "\u{0C95}\u{0CBC}\u{0BC6}";
        let kn_visual = "\u{0BC6}\u{0C95}\u{0CBC}";
        assert_eq!(to_logical(kn_visual), kn_logical);
        assert_eq!(to_visual(kn_logical), kn_visual);
    }

    #[test]
    fn reph_is_drawn_after_its_syllable() {
        for (logical, visual) in [
            // धर्म: ध र् म / ध म र्
            ("\u{0927}\u{0930}\u{094D}\u{092E}", "\u{0927}\u{092E}\u{0930}\u{094D}"),
            // कीर्ति: the reph's syllable also has a pre-base vowel sign.
            ("\u{0915}\u{0940}\u{0930}\u{094D}\u{0924}\u{093F}", "\u{0915}\u{0940}\u{093F}\u{0924}\u{0930}\u{094D}"),
            // सूर्य: a conjunct-free syllable at the end; कार्यों: anusvara stays after the reph.
            ("\u{0938}\u{0942}\u{0930}\u{094D}\u{092F}", "\u{0938}\u{0942}\u{092F}\u{0930}\u{094D}"),
            ("\u{0915}\u{093E}\u{0930}\u{094D}\u{092F}\u{094B}\u{0902}", "\u{0915}\u{093E}\u{092F}\u{094B}\u{0930}\u{094D}\u{0902}"),
            // वर्त्मान-like cluster: र्त्म, the reph over a two-consonant cluster.
            ("\u{0935}\u{0930}\u{094D}\u{0924}\u{094D}\u{092E}", "\u{0935}\u{0924}\u{094D}\u{092E}\u{0930}\u{094D}"),
            // धर्मनि: the next syllable has a pre-base vowel sign, drawn after the reph.
            ("\u{0927}\u{0930}\u{094D}\u{092E}\u{0928}\u{093F}", "\u{0927}\u{092E}\u{0930}\u{094D}\u{093F}\u{0928}"),
            // The same in Gujarati, with a vowel sign in the reph's syllable: માર્ગોનિ.
            ("\u{0AAE}\u{0ABE}\u{0AB0}\u{0ACD}\u{0A97}\u{0ACB}\u{0AA8}\u{0ABF}", "\u{0AAE}\u{0ABE}\u{0A97}\u{0ACB}\u{0AB0}\u{0ACD}\u{0ABF}\u{0AA8}"),
            // Gujarati ધર્મ and a reph before another word: ધર્મ કર્મ.
            ("\u{0AA7}\u{0AB0}\u{0ACD}\u{0AAE}", "\u{0AA7}\u{0AAE}\u{0AB0}\u{0ACD}"),
            (
                "\u{0AA7}\u{0AB0}\u{0ACD}\u{0AAE} \u{0A95}\u{0AB0}\u{0ACD}\u{0AAE}",
                "\u{0AA7}\u{0AAE}\u{0AB0}\u{0ACD} \u{0A95}\u{0AAE}\u{0AB0}\u{0ACD}",
            ),
        ] {
            assert_eq!(to_visual(logical), visual, "{logical}");
            assert_eq!(to_logical(visual), logical, "{visual}");
        }
        // धर्मशाला: the next syllable starts with a consonant.
        let logical = "\u{0927}\u{0930}\u{094D}\u{092E}\u{0936}\u{093E}\u{0932}\u{093E}";
        let visual = "\u{0927}\u{092E}\u{0930}\u{094D}\u{0936}\u{093E}\u{0932}\u{093E}";
        assert_eq!(to_visual(logical), visual);
        assert_eq!(to_logical(visual), logical);
        // A RA below a consonant (क्र), joined to one through a ZWJ (क्‍र्य), and an eyelash RA
        // (र्‍य) are not rephs.
        for s in ["\u{0915}\u{094D}\u{0930}", "\u{0915}\u{094D}\u{200D}\u{0930}\u{094D}\u{092F}", "\u{0930}\u{094D}\u{200D}\u{092F}"] {
            assert_eq!(to_visual(s), s);
            assert_eq!(to_logical(s), s);
        }
    }

    #[test]
    fn visual_order_shows_in_text_typing_order_never_has() {
        // Drawn: ि first in किताब, in a sentence, and in कीर्ति; a reph before a vowel sign;
        // Gujarati િ first in કિતાબ.
        for visual in [
            "\u{093F}\u{0915}\u{0924}\u{093E}\u{092C}",
            "\u{092E}\u{0947} \u{093F}\u{0926}\u{0928}",
            "\u{0915}\u{0940}\u{093F}\u{0924}\u{0930}\u{094D}",
            "\u{0924}\u{0930}\u{094D}\u{093E}",
            "\u{0ABF}\u{0A95}\u{0AA4}\u{0ABE}\u{0AAC}",
        ] {
            assert!(shows_visual_order(visual), "{visual}");
        }
        // Typing order, or drawing order that reads as valid text: बढ़िया drawn as ब ि ढ़ या, and
        // धर्म drawn ध म र्, which reads like a word ending in a dead RA (पुनर्, ધમર્).
        for text in [
            "\u{0915}\u{093F}\u{0924}\u{093E}\u{092C}",
            "\u{092C}\u{093F}\u{0922}\u{093C}\u{092F}\u{093E}",
            "\u{0927}\u{0930}\u{094D}\u{092E}",
            "\u{092A}\u{0941}\u{0928}\u{0930}\u{094D}",
            "\u{0927}\u{092E}\u{0930}\u{094D} \u{0939}\u{0948}",
            "\u{0AA7}\u{0AAE}\u{0AB0}\u{0ACD}",
            "\u{0A95}\u{0ABF}\u{0AA4}\u{0ABE}\u{0AAC}",
            "Hello",
            "\u{093F}",
        ] {
            assert!(!shows_visual_order(text), "{text}");
        }
    }

    #[test]
    fn tamil_aytham_stays_in_place_after_its_syllable() {
        let logical = "\u{0BB5}\u{0BC6}\u{0B83}\u{0B95}\u{0BBE}\u{0BAE}\u{0BC8}";
        let visual = "\u{0BC6}\u{0BB5}\u{0B83}\u{0B95}\u{0BBE}\u{0BC8}\u{0BAE}";
        assert_eq!(to_visual(logical), visual);
        assert_eq!(to_logical(visual), logical);
    }
}
