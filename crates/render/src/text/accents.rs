//! TeX's accents drawn as glyphs of their own. pdflatex's OT1 fonts have no accented letters: they
//! draw `\'e` as an acute accent glyph and an `e`, so the text a page gives is "´e", not "é". These
//! put such an accent back on its letter.

/// The combining mark a spacing accent glyph stands for.
pub fn mark_of(c: char) -> Option<char> {
    Some(match c {
        '´' | '\u{2CA}' => '\u{301}',
        '`' | '\u{2CB}' => '\u{300}',
        '¨' => '\u{308}',
        'ˆ' | '^' => '\u{302}',
        '˜' | '~' => '\u{303}',
        '¸' => '\u{327}',
        'ˇ' => '\u{30C}',
        '˘' => '\u{306}',
        '˙' => '\u{307}',
        '¯' => '\u{304}',
        '˝' => '\u{30B}',
        '˚' => '\u{30A}',
        '˛' => '\u{328}',
        _ => return None,
    })
}

/// `base` with `mark` as one character, for the letters Latin accents make; `None` when there is no
/// such character (the pair is then written as the letter and the combining mark).
pub fn precompose(base: char, mark: char) -> Option<char> {
    // Rows: a mark, the letters it takes, the letters it makes (one to one).
    const TABLE: [(char, &str, &str); 12] = [
        ('\u{301}', "aeiouyAEIOUYcnszrlgCNSZRLG", "áéíóúýÁÉÍÓÚÝćńśźŕĺǵĆŃŚŹŔĹǴ"),
        ('\u{300}', "aeiouAEIOUn", "àèìòùÀÈÌÒÙǹ"),
        ('\u{302}', "aeiouAEIOUcgshjwyCGSHJWY", "âêîôûÂÊÎÔÛĉĝŝĥĵŵŷĈĜŜĤĴŴŶ"),
        ('\u{308}', "aeiouyAEIOUY", "äëïöüÿÄËÏÖÜŸ"),
        ('\u{303}', "anoAINOUiu", "ãñõÃĨÑÕŨĩũ"),
        ('\u{327}', "cstgklnrCSTGKLNR", "çşţģķļņŗÇŞŢĢĶĻŅŖ"),
        ('\u{30C}', "cdenrstzCDENRSTZ", "čďěňřšťžČĎĚŇŘŠŤŽ"),
        ('\u{306}', "agouAGOU", "ăğŏŭĂĞŎŬ"),
        ('\u{307}', "czegCZEGI", "ċżėġĊŻĖĠİ"),
        ('\u{304}', "aeiouAEIOU", "āēīōūĀĒĪŌŪ"),
        ('\u{30B}', "ouOU", "őűŐŰ"),
        ('\u{30A}', "auAU", "åůÅŮ"),
    ];
    // A dotless i takes the accent as an i does.
    let base = match base {
        'ı' => 'i',
        'ȷ' => 'j',
        b => b,
    };
    let (_, from, to) = TABLE.iter().find(|(m, _, _)| *m == mark)?;
    let at = from.chars().position(|c| c == base)?;
    to.chars().nth(at)
}

/// `text` with each spacing accent that sits in a word put on its letter, when there is no glyph
/// geometry to say which letter it is over (a heading's text). TeX writes the accent before its
/// letter, so it goes on the letter after it, else on the letter before it. Left as it is: an
/// accent that touches no letter or makes no precomposed letter, an ASCII `^` or `~` (text, not
/// accents, outside TeX's fonts), a grave `` ` `` that isn't inside a word ("Probl`eme"), and an
/// acute before a final s ("Hilbert´s", an apostrophe typed as an accent).
pub fn compose_spacing_accents(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let letter = |k: Option<usize>| k.and_then(|k| chars.get(k)).is_some_and(|c| c.is_alphabetic());
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        let mark = if matches!(c, '^' | '~') { None } else { mark_of(c) };
        if let Some(mark) = mark {
            let (before, after) = (letter(i.checked_sub(1)), letter(i.checked_add(1)));
            let possessive = mark == '\u{301}' && before && chars.get(i + 1) == Some(&'s') && !letter(i.checked_add(2));
            if c != '`' || (before && after) {
                // On the letter after it.
                if after
                    && !possessive
                    && let Some(p) = chars.get(i + 1).and_then(|&n| precompose(n, mark))
                {
                    out.push(p);
                    i += 2;
                    continue;
                }
                // On the letter before it.
                if before
                    && c != '`'
                    && !possessive
                    && let Some(p) = out.chars().last().and_then(|b| precompose(b, mark))
                {
                    out.pop();
                    out.push(p);
                    i += 1;
                    continue;
                }
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tex_accents_go_on_their_letters() {
        for (from, to) in [
            ("Poincar\u{b4}e", "Poincar\u{e9}"),
            ("Probl`eme", "Probl\u{e8}me"),
            ("Schr\u{a8}odinger", "Schr\u{f6}dinger"),
            ("Erd\u{2dd}os", "Erd\u{151}s"),
            ("\u{2c7}Cech", "\u{10c}ech"),
            ("na\u{a8}\u{131}ve", "na\u{ef}ve"),
            // The accent after its letter, when nothing follows it.
            ("caf\u{e9}", "caf\u{e9}"),
            ("cafe\u{b4}", "caf\u{e9}"),
        ] {
            assert_eq!(compose_spacing_accents(from), to, "{from:?}");
        }
    }

    #[test]
    fn text_that_only_looks_like_an_accent_is_left_alone() {
        for text in ["x^2 + y~z", "`quoted`", "a ` b", "Hilbert\u{b4}s theorem", "\u{b4}", "1\u{b4}2", "Gauss"] {
            assert_eq!(compose_spacing_accents(text), text, "{text:?}");
        }
    }
}
