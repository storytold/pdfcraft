//! East Asian date, time and number pictures (XFA 3.3, "Asian Date, Time and Number
//! Considerations", pp. 1160-1166; the Asian date symbols, pp. 1169-1170).
//!
//! A picture clause is East Asian when it uses full-width characters (U+FF01-U+FF5E) or an
//! era token (a run of `g`/`G`). Full-width symbols ask for full-width output (digits
//! U+FF10-U+FF19, full-width letters and punctuation in place of ASCII); full-width four-letter
//! month and day tokens (`MMMM`, `DDDD`) select the ideographic style, where digits are the
//! locale ideographs and small numbers are composed by the tens rule (32 -> 三十二, 10 -> 十).
//! An era token (`g`, `gg`, `ggg`) names the era in its three styles (Latin letter, one
//! ideograph, two ideographs); a year symbol after it counts years from the era's start, and
//! the first year of a Japanese era is written 元 rather than 1.

/// The era system a picture's locale selects.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum EraSystem {
    /// The Japanese imperial eras (Meiji to Reiwa), each with its own name and start.
    Japanese,
    /// The Korean Dangun era: a single era, the year is the Gregorian year + 2333.
    Korean,
    /// The Taiwanese Minguo era: a single era, the year is the Gregorian year - 1911.
    Taiwanese,
    /// The Thai Buddhist era: a single era, the year is the Gregorian year + 543.
    Thai,
}

/// The era a `g`/`gg`/`ggg` token names, in its three styles.
struct EraName {
    /// `g`: a Latin letter.
    latin: &'static str,
    /// `gg`: one ideograph.
    one: &'static str,
    /// `ggg`: two ideographs.
    two: &'static str,
}

struct Era {
    /// The era's first day: `(year, month, day)`.
    start: (i64, u32, u32),
    name: EraName,
}

/// The Japanese eras, in order: each begins where the previous ends, and the last is open.
const JAPANESE_ERAS: &[Era] = &[
    Era { start: (1868, 1, 1), name: EraName { latin: "M", one: "明", two: "明治" } },
    Era { start: (1912, 7, 30), name: EraName { latin: "T", one: "大", two: "大正" } },
    Era { start: (1926, 12, 25), name: EraName { latin: "S", one: "昭", two: "昭和" } },
    Era { start: (1989, 1, 8), name: EraName { latin: "H", one: "平", two: "平成" } },
    Era { start: (2019, 5, 1), name: EraName { latin: "R", one: "令", two: "令和" } },
];

/// The single eras of the offset systems, for [`match_era`].
static KOREAN_ERA: Era = Era { start: (0, 1, 1), name: EraName { latin: "D", one: "단", two: "단군" } };
static TAIWANESE_ERA: Era = Era { start: (0, 1, 1), name: EraName { latin: "M", one: "民", two: "民國" } };
static THAI_ERA: Era = Era { start: (0, 1, 1), name: EraName { latin: "B", one: "พ", two: "พ.ศ." } };

/// The ideographs for the digits 0-9.
const IDEOGRAPH_DIGITS: [char; 10] = ['〇', '一', '二', '三', '四', '五', '六', '七', '八', '九'];

/// The tens ideograph (十).
const TENS: char = '十';

/// The first year of a Japanese era, written 元 rather than 1.
const FIRST_YEAR: char = '元';

/// Whether `pattern` is an East Asian date picture: it has a full-width character or an era
/// token (a `g`/`G`).
pub(crate) fn is_asian(pattern: &str) -> bool {
    pattern.chars().any(|c| (0xFF01..=0xFF5E).contains(&(c as u32)) || matches!(c, 'g' | 'G'))
}

/// The era system a locale selects (the language part, and the region for `zh`).
pub(crate) fn era_system(locale: Option<&str>) -> EraSystem {
    let Some(locale) = locale.map(str::trim).filter(|l| !l.is_empty()) else {
        return EraSystem::Japanese;
    };
    let lower = locale.to_ascii_lowercase();
    let (lang, region) = lower.split_once('_').unwrap_or((lower.as_str(), ""));
    match lang {
        "ko" => EraSystem::Korean,
        "th" => EraSystem::Thai,
        "zh" if region == "tw" => EraSystem::Taiwanese,
        _ => EraSystem::Japanese,
    }
}

impl EraSystem {
    /// The tag [`encode`] puts in a pattern's prefix.
    fn tag(self) -> &'static str {
        match self {
            EraSystem::Japanese => "ja",
            EraSystem::Korean => "ko",
            EraSystem::Taiwanese => "tw",
            EraSystem::Thai => "th",
        }
    }
}

/// The prefix [`date_letters`](super::dates::date_letters) puts in front of an East Asian
/// pattern: `\u{1}` + the era system's tag + `\u{1}`.
pub(crate) const PREFIX: char = '\u{1}';

/// `era` as a pattern prefix (see [`PREFIX`]).
pub(crate) fn encode(era: EraSystem) -> String {
    format!("{PREFIX}{}{PREFIX}", era.tag())
}

/// `pattern` with its prefix stripped: the clean pattern and the era system it names
/// (Japanese when there is no prefix).
pub(crate) fn decode(pattern: &str) -> (&str, EraSystem) {
    let Some(rest) = pattern.strip_prefix(PREFIX) else {
        return (pattern, EraSystem::Japanese);
    };
    let (tag, pattern) = rest.split_once(PREFIX).unwrap_or((rest, ""));
    let era = match tag {
        "ko" => EraSystem::Korean,
        "tw" => EraSystem::Taiwanese,
        "th" => EraSystem::Thai,
        _ => EraSystem::Japanese,
    };
    (pattern, era)
}

/// An ASCII character as its full-width form (digits, letters, `-`, `.`, `,`, `/`, `:`), or
/// itself when it has no full-width form.
fn to_fullwidth(c: char) -> char {
    let cp = c as u32;
    let fw = match c {
        '0'..='9' => 0xFF10 + cp - '0' as u32,
        '-' => 0xFF0D,
        '.' => 0xFF0E,
        ',' => 0xFF0C,
        '/' => 0xFF0F,
        ':' => 0xFF1A,
        'A'..='Z' => 0xFF21 + cp - 'A' as u32,
        'a'..='z' => 0xFF41 + cp - 'a' as u32,
        _ => return c,
    };
    char::from_u32(fw).unwrap_or(c)
}

/// A full-width character as its ASCII form, when it is one.
fn from_fullwidth(c: char) -> Option<char> {
    let cp = c as u32;
    if (0xFF10..=0xFF19).contains(&cp) {
        return char::from_u32(cp - 0xFF10 + '0' as u32);
    }
    match cp {
        0xFF0D => Some('-'),
        0xFF0E => Some('.'),
        0xFF0C => Some(','),
        0xFF0F => Some('/'),
        0xFF1A => Some(':'),
        _ if (0xFF21..=0xFF3A).contains(&cp) => char::from_u32(cp - 0xFF21 + 'A' as u32),
        _ if (0xFF41..=0xFF5A).contains(&cp) => char::from_u32(cp - 0xFF41 + 'a' as u32),
        _ => None,
    }
}

/// Whether `c` is a full-width character.
fn is_fullwidth(c: char) -> bool {
    (0xFF01..=0xFF5E).contains(&(c as u32))
}

/// The year symbols: `Y`, `y` and full-width `Ｙ`.
fn is_year(c: char) -> bool {
    matches!(c, 'Y' | 'y' | '\u{FF39}')
}

/// The month symbols: `M`, `m` and full-width `Ｍ`.
fn is_month(c: char) -> bool {
    matches!(c, 'M' | 'm' | '\u{FF2D}')
}

/// The day symbols: `D`, `d` and full-width `Ｄ`.
fn is_day(c: char) -> bool {
    matches!(c, 'D' | 'd' | '\u{FF24}')
}

/// The length of the run of `f`-matching characters at `chars[i]` (at least one).
fn run_len(chars: &[char], i: usize, f: impl Fn(char) -> bool) -> usize {
    let mut run = 1;
    while i + run < chars.len() && f(chars[i + run]) {
        run += 1;
    }
    run
}

/// `n`'s digits as full-width (2026 -> ２０２６).
fn fullwidth_num(n: i64) -> String {
    n.to_string().chars().map(to_fullwidth).collect()
}

/// `n`'s digits as ideographs (2026 -> 二〇二六).
#[cfg(test)]
fn ideographic_digits(n: i64) -> String {
    let s = if n < 0 { format!("-{}", -n) } else { n.to_string() };
    s.chars().map(|c| c.to_digit(10).map(|d| IDEOGRAPH_DIGITS[d as usize]).unwrap_or(c)).collect()
}

/// `n` (0-99) as an ideograph by the tens rule (32 -> 三十二, 10 -> 十, 15 -> 十五, 5 -> 五).
fn tens_rule(n: u32) -> String {
    let n = n % 100;
    let (tens, ones) = (n / 10, n % 10);
    let mut out = String::new();
    if tens == 0 {
        out.push(IDEOGRAPH_DIGITS[ones as usize]);
    } else {
        if tens > 1 {
            out.push(IDEOGRAPH_DIGITS[tens as usize]);
        }
        out.push(TENS);
        if ones > 0 {
            out.push(IDEOGRAPH_DIGITS[ones as usize]);
        }
    }
    out
}

/// The Japanese era active at `(y, m, d)`: the latest whose first day is not after it.
fn japanese_era(y: i64, m: u32, d: u32) -> &'static Era {
    let mut result = &JAPANESE_ERAS[0];
    for e in JAPANESE_ERAS.iter() {
        if (y, m, d) >= e.start {
            result = e;
        }
    }
    result
}

/// The year the era counts at `(y, m, d)`: the year from the era's start (Japanese), or the
/// era's offset year (Korean, Taiwanese, Thai).
fn era_year(era: EraSystem, y: i64, m: u32, d: u32) -> i64 {
    match era {
        EraSystem::Japanese => y - japanese_era(y, m, d).start.0 + 1,
        EraSystem::Korean => y + 2333,
        EraSystem::Taiwanese => y - 1911,
        EraSystem::Thai => y + 543,
    }
}

/// Whether `(y, m, d)` is the first year of its era (the Japanese eras only).
fn is_first_era_year(era: EraSystem, y: i64, m: u32, d: u32) -> bool {
    matches!(era, EraSystem::Japanese) && era_year(era, y, m, d) == 1
}

/// The era name a `g`/`gg`/`ggg` token shows for `(y, m, d)`.
fn era_name(era: EraSystem, y: i64, m: u32, d: u32, run: usize) -> String {
    match era {
        EraSystem::Japanese => {
            let e = japanese_era(y, m, d);
            match run {
                1 => e.name.latin.to_string(),
                2 => e.name.one.to_string(),
                _ => e.name.two.to_string(),
            }
        }
        EraSystem::Korean => match run {
            1 => "D".into(),
            2 => "단".into(),
            _ => "단군".into(),
        },
        EraSystem::Taiwanese => match run {
            1 => "M".into(),
            2 => "民".into(),
            _ => "民國".into(),
        },
        EraSystem::Thai => match run {
            1 => "B".into(),
            2 => "พ".into(),
            _ => "พ.ศ.".into(),
        },
    }
}

/// The era a read era `name` names (matched against its three styles), or `None` when none
/// does.
fn match_era(era: EraSystem, name: &str) -> Option<&'static Era> {
    match era {
        EraSystem::Japanese => JAPANESE_ERAS.iter().find(|e| name == e.name.latin || name == e.name.one || name == e.name.two),
        EraSystem::Korean => (name == "D" || name == "단" || name == "단군").then_some(&KOREAN_ERA),
        EraSystem::Taiwanese => (name == "M" || name == "民" || name == "民國").then_some(&TAIWANESE_ERA),
        EraSystem::Thai => (name == "B" || name == "พ" || name == "พ.ศ.").then_some(&THAI_ERA),
    }
}

/// `(y, m, d)` shown in the East Asian `pattern` under `era`.
pub(crate) fn format_asian(y: i64, m: u32, d: u32, pattern: &str, era: EraSystem) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let mut seen_era = false;
    while i < chars.len() {
        let c = chars[i];
        // An era token: a run of `g`/`G`.
        if matches!(c, 'g' | 'G') {
            let run = run_len(&chars, i, |c| matches!(c, 'g' | 'G'));
            i += run;
            seen_era = true;
            out.push_str(&era_name(era, y, m, d, run));
            continue;
        }
        // A year token: a run of `Y`/`y`/`Ｙ`.
        if is_year(c) {
            let run = run_len(&chars, i, is_year);
            let fw = is_fullwidth(c);
            i += run;
            if seen_era {
                if is_first_era_year(era, y, m, d) {
                    out.push(FIRST_YEAR);
                } else {
                    let v = era_year(era, y, m, d);
                    if fw {
                        out.push_str(&fullwidth_num(v));
                    } else {
                        out.push_str(&v.to_string());
                    }
                }
            } else if fw {
                out.push_str(&fullwidth_num(if run <= 2 { y.rem_euclid(100) } else { y }));
            } else if run <= 2 {
                out.push_str(&format!("{:02}", y.rem_euclid(100)));
            } else {
                out.push_str(&format!("{y:04}"));
            }
            continue;
        }
        // A month token: a run of `M`/`m`/`Ｍ`.
        if is_month(c) {
            let run = run_len(&chars, i, is_month);
            let fw = is_fullwidth(c);
            i += run;
            if fw && run >= 4 {
                out.push_str(&tens_rule(m));
            } else if fw {
                out.push_str(&fullwidth_num(i64::from(m)));
            } else if run == 1 {
                out.push_str(&m.to_string());
            } else {
                out.push_str(&format!("{m:02}"));
            }
            continue;
        }
        // A day token: a run of `D`/`d`/`Ｄ`.
        if is_day(c) {
            let run = run_len(&chars, i, is_day);
            let fw = is_fullwidth(c);
            i += run;
            if fw && run >= 4 {
                out.push_str(&tens_rule(d));
            } else if fw {
                out.push_str(&fullwidth_num(i64::from(d)));
            } else if run == 1 {
                out.push_str(&d.to_string());
            } else {
                out.push_str(&format!("{d:02}"));
            }
            continue;
        }
        // A literal.
        out.push(c);
        i += 1;
    }
    out
}

/// Read up to `max` digits (full-width or ASCII) from `txt`, advancing it.
fn read_digits(txt: &mut &str, max: usize) -> Option<i64> {
    let mut digits = String::new();
    for _ in 0..max {
        let Some(c) = txt.chars().next() else { break };
        let ascii = if is_fullwidth(c) { from_fullwidth(c) } else { Some(c) };
        let Some(d) = ascii.filter(|c| c.is_ascii_digit()) else { break };
        digits.push(d);
        *txt = &txt[c.len_utf8()..];
    }
    if digits.is_empty() {
        return None;
    }
    digits.parse().ok()
}

/// Read `count` ideographs (digit by digit) from `txt`, advancing it.
#[cfg(test)]
fn read_ideographic_digits(txt: &mut &str, count: usize) -> Option<i64> {
    let mut value = 0i64;
    for _ in 0..count {
        let c = txt.chars().next()?;
        let d = IDEOGRAPH_DIGITS.iter().position(|&id| id == c)? as i64;
        value = value * 10 + d;
        *txt = &txt[c.len_utf8()..];
    }
    Some(value)
}

/// Read a tens-rule ideographic number (0-99) from `txt`, advancing it.
fn read_ideographic_tens(txt: &mut &str) -> Option<i64> {
    let digit = |c: char| IDEOGRAPH_DIGITS.iter().position(|&id| id == c);
    let c = txt.chars().next()?;
    *txt = &txt[c.len_utf8()..];
    if c == TENS {
        // 10-19: 十 + optional ones.
        let Some(oc) = txt.chars().next() else { return Some(10) };
        let Some(ones) = digit(oc) else { return Some(10) };
        *txt = &txt[oc.len_utf8()..];
        return Some(10 + ones as i64);
    }
    let tens = digit(c)?;
    if tens <= 1 {
        // A single digit 0-1.
        return Some(tens as i64);
    }
    // 20-99: tens digit + 十 + optional ones.
    let tc = txt.chars().next()?;
    if tc != TENS {
        return None;
    }
    *txt = &txt[tc.len_utf8()..];
    let Some(oc) = txt.chars().next() else { return Some((tens as i64) * 10) };
    let Some(ones) = digit(oc) else { return Some((tens as i64) * 10) };
    *txt = &txt[oc.len_utf8()..];
    Some((tens as i64) * 10 + ones as i64)
}

/// `text` read as `(y, m, d)` by the East Asian `pattern` under `era`.
pub(crate) fn parse_asian(text: &str, pattern: &str, era: EraSystem) -> Option<(i64, u32, u32)> {
    let text = text.trim();
    let chars: Vec<char> = pattern.chars().collect();
    let mut txt = text;
    let mut y: Option<i64> = None;
    let mut m: Option<u32> = None;
    let mut d: Option<u32> = None;
    let mut seen_era = false;
    let mut era_name_read: Option<String> = None;
    let mut era_year_read: Option<i64> = None;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        // An era token.
        if matches!(c, 'g' | 'G') {
            let run = run_len(&chars, i, |c| matches!(c, 'g' | 'G'));
            i += run;
            seen_era = true;
            // The era name is one character for `g`/`gg` and two for `ggg`.
            let count = match run {
                1 | 2 => 1,
                _ => 2,
            };
            let name: String = txt.chars().take(count).collect();
            if name.is_empty() {
                return None;
            }
            txt = &txt[name.len()..];
            era_name_read = Some(name);
            continue;
        }
        // A year token.
        if is_year(c) {
            let run = run_len(&chars, i, is_year);
            i += run;
            if seen_era {
                // The era year: 元 (the first year) or a number.
                if txt.starts_with(FIRST_YEAR) {
                    era_year_read = Some(1);
                    txt = &txt[FIRST_YEAR.len_utf8()..];
                } else {
                    era_year_read = Some(read_digits(&mut txt, 4)?);
                }
            } else {
                let v = read_digits(&mut txt, if run <= 2 { 2 } else { run })?;
                y = Some(if run <= 2 { if v < 30 { 2000 + v } else { 1900 + v } } else { v });
            }
            continue;
        }
        // A month token.
        if is_month(c) {
            let run = run_len(&chars, i, is_month);
            let fw = is_fullwidth(c);
            i += run;
            let v = if fw && run >= 4 { read_ideographic_tens(&mut txt)? } else { read_digits(&mut txt, if run <= 2 { 2 } else { run })? };
            m = Some(v as u32);
            continue;
        }
        // A day token.
        if is_day(c) {
            let run = run_len(&chars, i, is_day);
            let fw = is_fullwidth(c);
            i += run;
            let v = if fw && run >= 4 { read_ideographic_tens(&mut txt)? } else { read_digits(&mut txt, if run <= 2 { 2 } else { run })? };
            d = Some(v as u32);
            continue;
        }
        // A literal.
        if !txt.starts_with(c) {
            return None;
        }
        txt = &txt[c.len_utf8()..];
        i += 1;
    }
    if !txt.is_empty() {
        return None;
    }
    // Resolve the year: a plain year, or the era year (from the era's start or offset).
    let y = match (y, era_year_read, era_name_read) {
        (Some(y), _, _) => y,
        (None, Some(ey), Some(en)) => {
            let e = match_era(era, &en)?;
            match era {
                EraSystem::Japanese => e.start.0 + ey - 1,
                EraSystem::Korean => ey - 2333,
                EraSystem::Taiwanese => ey + 1911,
                EraSystem::Thai => ey - 543,
            }
        }
        _ => return None,
    };
    let (m, d) = (m.unwrap_or(1), d.unwrap_or(1));
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some((y, m, d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fullwidth_symbols_convert_both_ways() {
        assert_eq!(to_fullwidth('2'), '\u{FF12}');
        assert_eq!(to_fullwidth('Y'), '\u{FF39}');
        assert_eq!(to_fullwidth('-'), '\u{FF0D}');
        assert_eq!(from_fullwidth('\u{FF12}'), Some('2'));
        assert_eq!(from_fullwidth('\u{FF39}'), Some('Y'));
        assert_eq!(from_fullwidth('2'), None);
    }

    #[test]
    fn ideographic_digits_are_digit_by_digit() {
        let s = ideographic_digits(2026);
        assert_eq!(s.chars().count(), 4);
        assert!(s.chars().all(|c| IDEOGRAPH_DIGITS.contains(&c)));
    }

    #[test]
    fn ideographic_year_round_trips() {
        // 二〇〇四 reads back as 2004.
        let s = ideographic_digits(2004);
        let mut txt = s.as_str();
        assert_eq!(read_ideographic_digits(&mut txt, 4), Some(2004));
        assert!(txt.is_empty());
    }

    #[test]
    fn tens_rule_composes_small_numbers() {
        assert_eq!(tens_rule(32).chars().count(), 3); // 三十二
        assert_eq!(tens_rule(10), "十");
        assert_eq!(tens_rule(15).starts_with('十'), true); // 十五
        assert_eq!(tens_rule(20).ends_with('十'), true); // 二十
        assert_eq!(tens_rule(5).chars().count(), 1); // 五
        // A round trip: the tens rule and its reader agree.
        let s32 = tens_rule(32);
        let mut txt = s32.as_str();
        assert_eq!(read_ideographic_tens(&mut txt), Some(32));
        let s10 = tens_rule(10);
        let mut txt = s10.as_str();
        assert_eq!(read_ideographic_tens(&mut txt), Some(10));
    }

    #[test]
    fn is_asian_detects_fullwidth_and_era_tokens() {
        assert!(is_asian("ＹＹＹＹ"));
        assert!(is_asian("gY"));
        assert!(!is_asian("YYYY-MM-DD"));
    }

    #[test]
    fn era_system_maps_locales() {
        assert_eq!(era_system(Some("ja_JP")), EraSystem::Japanese);
        assert_eq!(era_system(Some("ko_KR")), EraSystem::Korean);
        assert_eq!(era_system(Some("zh_TW")), EraSystem::Taiwanese);
        assert_eq!(era_system(Some("th_TH")), EraSystem::Thai);
        assert_eq!(era_system(None), EraSystem::Japanese);
    }

    #[test]
    fn japanese_era_counts_years_from_the_era_start() {
        // Heisei began 1989-01-08, so 2003 is its 15th year.
        assert_eq!(era_year(EraSystem::Japanese, 2003, 11, 3), 15);
        // Reiwa began 2019-05-01: the day before is still Heisei, the day after is Reiwa.
        assert_eq!(japanese_era(2019, 4, 30).name.latin, "H");
        assert_eq!(japanese_era(2019, 5, 1).name.latin, "R");
        assert_eq!(era_year(EraSystem::Japanese, 2019, 5, 1), 1);
    }

    #[test]
    fn the_first_year_of_an_era_is_written_gen() {
        // 2019-05-01 is the first year of Reiwa; 2020-05-02 is its second year.
        assert!(is_first_era_year(EraSystem::Japanese, 2019, 5, 1));
        assert!(!is_first_era_year(EraSystem::Japanese, 2020, 5, 2));
        // The first year of an era renders as 元, not 1.
        let s = format_asian(2019, 5, 1, "gY", EraSystem::Japanese);
        assert!(s.contains(FIRST_YEAR));
        assert!(!s.contains('1'));
    }

    #[test]
    fn format_fullwidth_symbols_give_fullwidth_output() {
        // A full-width Y/M/D picture of 2026-11-03.
        let s = format_asian(2026, 11, 3, "ＹＹＹＹ/ＭＭ/ＤＤ", EraSystem::Japanese);
        assert!(s.chars().any(|c| (0xFF10..=0xFF19).contains(&(c as u32))));
        // The full-width year is the year, digit by digit, in full-width.
        assert!(s.starts_with('\u{FF12}')); // ２
    }

    #[test]
    fn format_fullwidth_ddd_selects_the_ideographic_style() {
        // 11 -> 十一, 3 -> 三.
        let s = format_asian(2026, 11, 3, "ＭＭＭＭ/ＤＤＤＤ", EraSystem::Japanese);
        assert!(s.contains('十'));
        assert!(s.contains('三'));
    }

    #[test]
    fn format_era_symbols_name_the_era() {
        // H15 for 2003-11-03.
        let s = format_asian(2003, 11, 3, "gY", EraSystem::Japanese);
        assert_eq!(s, "H15");
        // The three styles: Latin letter, one ideograph, two ideographs.
        assert_eq!(format_asian(2003, 11, 3, "ggY", EraSystem::Japanese), "平15");
        assert_eq!(format_asian(2003, 11, 3, "gggY", EraSystem::Japanese), "平成15");
    }

    #[test]
    fn parse_fullwidth_input_gives_the_canonical_date() {
        let (y, m, d) = parse_asian("２０２６/１１/０３", "ＹＹＹＹ/ＭＭ/ＤＤ", EraSystem::Japanese).unwrap();
        assert_eq!((y, m, d), (2026, 11, 3));
    }

    #[test]
    fn parse_era_year_counts_from_the_era_start() {
        // H15/11/03 -> 2003-11-03.
        let (y, m, d) = parse_asian("H15/11/03", "gY/MM/DD", EraSystem::Japanese).unwrap();
        assert_eq!((y, m, d), (2003, 11, 3));
        // 元 is the first year of the era: R元 -> 2019-01-01.
        let (y, m, d) = parse_asian("R元", "gY", EraSystem::Japanese).unwrap();
        assert_eq!((y, m, d), (2019, 1, 1));
    }
}
