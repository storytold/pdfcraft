//! Text as it is drawn: an accented letter typed as its base letter and combining marks (`e` +
//! U+0301, as macOS writes file names) becomes the single character fonts have a glyph for.

use std::borrow::Cow;
use std::ops::Range;

use unicode_normalization::UnicodeNormalization;

/// `text` with every letter that Unicode also has as one character written as that character.
/// Only letters followed by combining marks, and Hangul syllables spelled in letters, are touched:
/// a full NFC would also replace ideographs and take Hebrew and Indic letters apart. The marks of
/// scripts drawn by a shaper stay as typed, and so does a letter that has no composed form. So do
/// signs: the bundled face draws `<` and U+0338 but has no `≮`.
///
/// For what is drawn, measured or checked. What is stored or searched stays as typed.
pub fn composed(text: &str) -> Cow<'_, str> {
    let mut out = String::new();
    let mut copied = 0;
    for (range, letter) in compositions(text) {
        out.push_str(text.get(copied..range.start).unwrap_or_default());
        out.push_str(&letter);
        copied = range.end;
    }
    if copied == 0 {
        return Cow::Borrowed(text);
    }
    out.push_str(text.get(copied..).unwrap_or_default());
    Cow::Owned(out)
}

/// The byte ranges of `text` that [`composed`] rewrites, in order, each with what it becomes.
pub fn compositions(text: &str) -> impl Iterator<Item = (Range<usize>, String)> + '_ {
    let mut chars = text.char_indices().peekable();
    std::iter::from_fn(move || {
        loop {
            let (start, base) = chars.next()?;
            let letter_end = start + base.len_utf8();
            let mut end = letter_end;
            while let Some((at, c)) = chars.next_if(|(_, c)| joins_letter(*c)) {
                end = at + c.len_utf8();
            }
            if end == letter_end {
                continue;
            }
            let letter: String = text.get(start..end).unwrap_or_default().nfc().collect();
            if !letter.starts_with(base) && letter.starts_with(char::is_alphabetic) && !letter.contains(is_hangul_letter) {
                return Some((start..end, letter));
            }
        }
    })
}

/// `text` with only characters of WinAnsiEncoding: a letter it has without its accents alone (`ř`) is
/// written so (`r`), and any other character it lacks is left out.
pub fn win_ansi_letters(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in composed(text).chars() {
        if crate::win_ansi_encodable(c) {
            out.push(c);
        } else if c.is_alphabetic() {
            out.extend(std::iter::once(c).nfd().filter(|part| crate::win_ansi_encodable(*part)));
        }
    }
    out
}

/// A mark or vowel that may compose with the letter before it: the combining diacritical marks,
/// the kana voicing marks, and the Hangul vowels and final consonants.
fn joins_letter(c: char) -> bool {
    is_accent(c) || matches!(c, '\u{3099}' | '\u{309A}' | '\u{1160}'..='\u{11FF}')
}

/// A combining diacritical mark (U+0300–U+036F), drawn on the letter before it.
pub(crate) fn is_accent(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36F}')
}

/// A Hangul letter left beside a composed syllable: an old spelling, which only reads as typed.
fn is_hangul_letter(c: char) -> bool {
    matches!(c, '\u{1100}'..='\u{11FF}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_with_marks_become_one_character_and_nothing_else_changes() {
        for (typed, drawn) in [
            ("Cafe\u{301} Mu\u{308}ller", "Café Müller"),
            ("S\u{327}ehir, Dvor\u{30C}a\u{301}k", "Şehir, Dvořák"),
            // Two marks, in either order.
            ("Vie\u{323}\u{302}t e\u{302}\u{323}", "Việt ệ"),
            ("\u{ea}\u{323}", "ệ"),
            // A mark that composes with the letter under the accent it already has.
            ("\u{e9}\u{323} e\u{301}\u{323}", "ẹ\u{301} ẹ\u{301}"),
            ("и\u{306} \u{3b1}\u{301}", "й ά"),
            ("か\u{3099}ハ\u{309A}", "がパ"),
            ("\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}", "한글"),
            // The mark with no composed form stays, on the letter the others composed with.
            ("o\u{308}\u{332}", "ö\u{332}"),
        ] {
            assert_eq!(composed(typed), drawn, "{typed:?}");
            assert_eq!(composed(drawn), drawn, "{drawn:?} is drawn as it is");
        }
        for kept in [
            "",
            "Café",
            "\u{301}",
            "i\u{307} q\u{301} q\u{301}\u{323}",
            // Signs, not letters.
            "<\u{338} \u{2192}\u{338}",
            // Characters a full NFC, or NFKC, replaces: the angstrom sign, a compatibility
            // ideograph, a ligature, a superscript, a full-width letter.
            "\u{212b} \u{fa19} \u{fb01} \u{b2} \u{ff21}",
            // Hebrew, Arabic, Thai and Indic, whose marks their shapers place.
            "\u{fb2a} \u{5e9}\u{5c1} \u{627}\u{653} \u{e19}\u{e49}\u{e33} \u{958} \u{928}\u{93c} \u{9c7}\u{9be}",
            // An old Hangul spelling, and a vowel on its own.
            "\u{1112}\u{1161}\u{11ff} \u{1161}",
        ] {
            assert!(matches!(composed(kept), Cow::Borrowed(s) if s == kept), "{kept:?}: {:?}", composed(kept));
        }
    }

    /// Text a tool accepted as typed is still accepted composed.
    #[test]
    fn the_bundled_face_has_every_composed_letter_whose_spelling_it_has() {
        let drawn = |c: char| crate::win_ansi_encodable(c) || crate::latin_has(c);
        let mut checked = 0;
        for c in '\u{80}'..='\u{ffff}' {
            let mut spelling = String::new();
            unicode_normalization::char::decompose_canonical(c, |part| spelling.push(part));
            if spelling.chars().all(drawn) && composed(&spelling) != spelling {
                assert!(composed(&spelling).chars().all(drawn), "{c} (U+{:04X})", u32::from(c));
                checked += 1;
            }
        }
        assert!(checked > 0);
    }

    #[test]
    fn letters_win_ansi_lacks_lose_only_their_accents() {
        for (text, shown) in [
            ("Dvořák.pdf", "Dvorák.pdf"),
            ("Dvor\u{30C}a\u{301}k.pdf", "Dvorák.pdf"),
            ("Vie\u{323}\u{302}t Š i\u{307}", "Viet Š i"),
            ("a ≠ b Ж 한 café", "a  b   café"),
        ] {
            assert_eq!(win_ansi_letters(text), shown, "{text:?}");
        }
    }

    #[test]
    fn compositions_name_the_bytes_they_replace() {
        let text = "ae\u{301} i\u{307} u\u{308}";
        let replaced: Vec<_> = compositions(text).map(|(range, letter)| (&text[range], letter)).collect();
        assert_eq!(replaced, [("e\u{301}", "é".to_string()), ("u\u{308}", "ü".to_string())]);
    }
}
