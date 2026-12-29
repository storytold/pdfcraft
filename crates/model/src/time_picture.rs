//! Shared bounded parser for time-picture values used by XFA display and data saving.

/// Literal separators that a generated XFA time pattern can carry unchanged
/// through the widget's quoted script argument and the data parser.
pub fn is_time_separator(c: char) -> bool {
    c == ' ' || (c.is_ascii_punctuation() && !matches!(c, '"' | '\\' | '{' | '}'))
}

/// The tokens of an Acrobat time pattern: runs of `H`, `h`, `M`, `s` or `t`, or a literal
/// character.
pub fn time_tokens(pattern: &str) -> Vec<String> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let mut j = i + 1;
        if "HhMst".contains(c) {
            while j < chars.len() && chars[j] == c {
                j += 1;
            }
        }
        out.push(chars[i..j].iter().collect());
        i = j;
    }
    out
}

/// A time typed in `pattern` as the canonical `HH:MM:SS`, or `None` when it doesn't match. The
/// hour letters say whether it is a 12-hour (`h`, with `tt`) or a 24-hour (`H`) hour. A pattern
/// with more than one hour, minute, second or AM/PM isn't read: a time has one of each, and the
/// pattern can come from a file (`AFTime_KeystrokeEx`), where repeats would make reading it slow.
pub fn pattern_to_canonical(text: &str, pattern: &str) -> Option<String> {
    let tokens = checked_tokens(pattern)?;
    let (h, m, s) = read_tokens(&tokens, text.trim(), Read::default(), None)?;
    Some(format!("{h:02}:{m:02}:{s:02}"))
}

/// Whether the same edit-picture value admits two distinct times. Uses the same bounded
/// parser and leaves the normal first-match typing behavior unchanged.
pub fn time_pattern_is_ambiguous(text: &str, pattern: &str) -> bool {
    let Some(tokens) = checked_tokens(pattern) else { return false };
    let Some(first) = read_tokens(&tokens, text.trim(), Read::default(), None) else { return false };
    read_tokens(&tokens, text.trim(), Read::default(), Some(first)).is_some()
}

fn checked_tokens(pattern: &str) -> Option<Vec<String>> {
    let tokens = time_tokens(pattern);
    let kind = |t: &String| match t.chars().next() {
        Some('H' | 'h') => Some('H'),
        Some(c @ ('M' | 's' | 't')) => Some(c),
        _ => None,
    };
    for k in ['H', 'M', 's', 't'] {
        if tokens.iter().filter(|t| kind(t) == Some(k)).count() > 1 {
            return None;
        }
    }
    Some(tokens)
}

/// What [`read_tokens`] has read so far.
#[derive(Clone, Copy, Default)]
struct Read {
    hour: Option<u32>,
    minute: u32,
    second: u32,
    twelve: bool,
    pm: bool,
}

/// `rest` read against `tokens` as hours, minutes and seconds. A one-letter number (`H`, `M`, …)
/// takes two digits or one, whichever lets the rest match, so `905` reads in `HMM` as 9:05. Only
/// a number tries more than one way, so with one of each the search is at most eight ways deep
/// and three calls down, however long the literal text between them.
fn read_tokens(mut tokens: &[String], mut rest: &str, mut r: Read, excluded: Option<(u32, u32, u32)>) -> Option<(u32, u32, u32)> {
    loop {
        let Some((t, more)) = tokens.split_first() else {
            if !rest.is_empty() {
                return None;
            }
            let mut h = r.hour?;
            if r.twelve {
                if !(1..=12).contains(&h) {
                    return None;
                }
                h = h % 12 + if r.pm { 12 } else { 0 };
            }
            let time = (h, r.minute, r.second);
            return (h < 24 && r.minute < 60 && r.second < 60 && excluded != Some(time)).then_some(time);
        };
        tokens = more;
        match t.as_str() {
            "HH" | "H" | "hh" | "h" | "MM" | "M" | "ss" | "s" => {
                let digits = rest.chars().take_while(char::is_ascii_digit).count();
                let widths: &[usize] = if t.len() == 2 { &[2] } else { &[2, 1] };
                return widths.iter().filter(|&&w| w <= digits).find_map(|&w| {
                    let v: u32 = rest[..w].parse().ok()?;
                    let mut r = r;
                    match t.as_bytes()[0] {
                        b'H' => r.hour = Some(v),
                        b'h' => (r.hour, r.twelve) = (Some(v), true),
                        b'M' => r.minute = v,
                        _ => r.second = v,
                    }
                    read_tokens(tokens, &rest[w..], r, excluded)
                });
            }
            "tt" | "t" => {
                let upper = rest.to_ascii_uppercase();
                let (pm, len) = if upper.starts_with("AM") {
                    (false, 2)
                } else if upper.starts_with("PM") {
                    (true, 2)
                } else if upper.starts_with('A') {
                    (false, 1)
                } else if upper.starts_with('P') {
                    (true, 1)
                } else {
                    return None;
                };
                r.pm = pm;
                rest = &rest[len..];
            }
            // A space in the pattern matches any run of spaces, or none before AM/PM.
            " " => rest = rest.trim_start(),
            lit => rest = rest.strip_prefix(lit)?,
        }
    }
}

#[cfg(test)]
mod ambiguity_tests {
    use super::*;

    #[test]
    fn reports_only_distinct_valid_readings_without_changing_normal_parse() {
        assert_eq!(pattern_to_canonical("111", "HM").as_deref(), Some("11:01:00"));
        assert!(time_pattern_is_ambiguous("111", "HM"));
        assert!(!time_pattern_is_ambiguous("000", "HM"));
        assert!(!time_pattern_is_ambiguous("0111", "HM"));
        assert!(!time_pattern_is_ambiguous("999", "HM"));
        assert!(!time_pattern_is_ambiguous("111", "HHMHH"));
    }
}
