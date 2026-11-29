//! XFA time fields (#8411): a time picture clause as an Acrobat time pattern, and a time of day
//! between its canonical form in the data (`HH:MM:SS`, XFA 3.3 "Canonical Format", p. 1046) and
//! that pattern.

use super::Field;
use crate::model::Ui;

/// The pattern a time field without a time picture shows and is typed in: the canonical form.
pub(crate) const CANONICAL_TIME: &str = "HH:MM:ss";

/// The Acrobat time pattern (`AFTime_FormatEx` letters: `h`/`hh` and `H`/`HH` hours, `M`/`MM`
/// minutes, `s`/`ss` seconds, `tt` AM or PM) of an XFA time picture clause such as
/// `time{h:MM A}` (XFA 3.3, "Time Pictures", pp. 1173–1174), or `None` when it isn't one or has
/// a symbol this doesn't read (`k`, `K`, `FFF`, zones, quoted text).
pub(crate) fn time_letters(picture: &str) -> Option<String> {
    // Of several alternatives, the first: the one a field shows and keeps its value in.
    let first = crate::picture::alternatives(picture).into_iter().next()?;
    let inner = first.trim().strip_prefix("time")?.trim_start().strip_prefix('{')?.strip_suffix('}')?;
    let chars: Vec<char> = inner.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let mut j = i;
        while j < chars.len() && chars[j] == c {
            j += 1;
        }
        let run = j - i;
        match (c, run) {
            ('H' | 'h' | 'M', 1 | 2) => out.extend(std::iter::repeat_n(c, run)),
            // XFA's seconds are `S`; Acrobat's are `s`.
            ('S', 1 | 2) => out.extend(std::iter::repeat_n('s', run)),
            ('A', 1) => out.push_str("tt"),
            (':' | '.' | ' ' | '-' | ',', _) => out.extend(std::iter::repeat_n(c, run)),
            _ => return None,
        }
        i = j;
    }
    out.chars().any(|c| matches!(c, 'H' | 'h')).then_some(out)
}

/// Whether `f` holds a time of day: a date-time widget whose value is a `<time/>` or whose edit
/// or display picture is a time picture.
pub(crate) fn is_time_field(f: &Field) -> bool {
    let time_picture = |p: &Option<String>| p.as_deref().is_some_and(is_time_picture);
    f.ui == Ui::DateTimeEdit && (f.time || time_picture(&f.picture) || time_picture(&f.display_picture))
}

/// Whether the first alternative of `picture` is a time clause alone (`time{…}`), not a date and
/// time picture such as `time{HH:MM} date{YYYY-MM-DD}`, which stays a date field.
fn is_time_picture(picture: &str) -> bool {
    let Some(first) = crate::picture::alternatives(picture).into_iter().next() else { return false };
    let Some(body) = first.trim().strip_prefix("time").map(str::trim_start).and_then(|b| b.strip_prefix('{')) else { return false };
    body.split_once('}').is_some_and(|(_, after)| after.trim().is_empty())
}

/// The pattern a time field is typed in: its edit picture's, else its display picture's, else
/// the canonical one.
pub(crate) fn time_pattern(f: &Field) -> String {
    [&f.picture, &f.display_picture].into_iter().find_map(|p| p.as_deref().and_then(time_letters)).unwrap_or_else(|| CANONICAL_TIME.to_string())
}

/// The tokens of an Acrobat time pattern: runs of `H`, `h`, `M`, `s` or `t`, or a literal
/// character.
fn time_tokens(pattern: &str) -> Vec<String> {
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

/// A canonical time (`HH:MM:SS`, `HH:MM`, `HH`, their basic forms `HHMMSS` and `HHMM`, with
/// optional `.FFF` milliseconds and a zone, which are dropped) as hours, minutes and seconds.
fn read_canonical(text: &str) -> Option<(u32, u32, u32)> {
    let t = text.trim();
    let t = t.strip_suffix('Z').unwrap_or(t);
    // A zone offset after the time: `+01:00`, `-0500`, `+01`.
    let t = match t.find(['+', '-']) {
        Some(at) => {
            let zone = t[at + 1..].replace(':', "");
            if !matches!(zone.len(), 2 | 4) || !zone.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            &t[..at]
        }
        None => t,
    };
    let t = t.split_once('.').map_or(t, |(time, ms)| if !ms.is_empty() && ms.chars().all(|c| c.is_ascii_digit()) { time } else { "" });
    let parts: Vec<&str> = if t.contains(':') {
        t.split(':').collect()
    } else if matches!(t.len(), 2 | 4 | 6) && t.is_ascii() {
        (0..t.len()).step_by(2).map(|i| &t[i..i + 2]).collect()
    } else {
        return None;
    };
    if parts.is_empty() || parts.len() > 3 || parts.iter().any(|p| p.len() != 2 || !p.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    let n = |i: usize| parts.get(i).map_or(Some(0), |p| p.parse::<u32>().ok());
    let (h, m, s) = (n(0)?, n(1)?, n(2)?);
    (h < 24 && m < 60 && s < 60).then_some((h, m, s))
}

/// The canonical time `canonical` shown in `pattern` (`14:30:00` in `h:MM tt` → `2:30 PM`). A
/// value that isn't a canonical time comes back as it is: XFA keeps input no picture reads
/// (p. 156), and a data value is read canonically first, whatever order the picture puts its
/// fields in.
pub(crate) fn canonical_to_pattern(canonical: &str, pattern: &str) -> String {
    let Some((h, m, s)) = read_canonical(canonical) else { return canonical.to_string() };
    let h12 = if h % 12 == 0 { 12 } else { h % 12 };
    let mut out = String::new();
    for t in time_tokens(pattern) {
        match t.as_str() {
            "HH" => out.push_str(&format!("{h:02}")),
            "H" => out.push_str(&h.to_string()),
            "hh" => out.push_str(&format!("{h12:02}")),
            "h" => out.push_str(&h12.to_string()),
            "MM" => out.push_str(&format!("{m:02}")),
            "M" => out.push_str(&m.to_string()),
            "ss" => out.push_str(&format!("{s:02}")),
            "s" => out.push_str(&s.to_string()),
            "tt" => out.push_str(if h < 12 { "AM" } else { "PM" }),
            "t" => out.push_str(if h < 12 { "A" } else { "P" }),
            lit => out.push_str(lit),
        }
    }
    out
}

/// A time typed in `pattern` as the canonical `HH:MM:SS`, or `None` when it doesn't match. The
/// hour letters say whether it is a 12-hour (`h`, with `tt`) or a 24-hour (`H`) hour. A pattern
/// with more than one hour, minute, second or AM/PM isn't read: a time has one of each, and the
/// pattern can come from a file (`AFTime_KeystrokeEx`), where repeats would make reading it slow.
pub(crate) fn pattern_to_canonical(text: &str, pattern: &str) -> Option<String> {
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
    let (h, m, s) = read_tokens(&tokens, text.trim(), Read::default())?;
    Some(format!("{h:02}:{m:02}:{s:02}"))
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
fn read_tokens(mut tokens: &[String], mut rest: &str, mut r: Read) -> Option<(u32, u32, u32)> {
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
            return (h < 24 && r.minute < 60 && r.second < 60).then_some((h, r.minute, r.second));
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
                    read_tokens(tokens, &rest[w..], r)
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

/// Whether a time field showing `text` in `pattern` still holds the data value `old`: `old` is a
/// canonical time and shows as `text`. Then `old` stays in the data as it is, with the seconds,
/// fraction or zone the pattern doesn't show.
pub(crate) fn shows_data_time(old: &str, text: &str, pattern: &str) -> bool {
    read_canonical(old).is_some() && canonical_to_pattern(old, pattern) == text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_pictures_become_acrobat_time_patterns() {
        assert_eq!(time_letters("time{h:MM A}").as_deref(), Some("h:MM tt"));
        assert_eq!(time_letters("time{HH:MM:SS}").as_deref(), Some("HH:MM:ss"));
        assert_eq!(time_letters("time{hh.MM}").as_deref(), Some("hh.MM"));
        assert_eq!(time_letters("time{HH:MM}|time{HHMM}").as_deref(), Some("HH:MM"), "the first alternative");
        // Symbols this doesn't read, and pictures that aren't time pictures.
        for p in ["time{HH:MM:SS.FFF}", "time{k:MM}", "time{HH:MM Z}", "date{YYYY-MM-DD}", "time{MM:SS}", "HH:MM", "date{YYYYMMDD}|time{HH:MM}"] {
            assert_eq!(time_letters(p), None, "{p}");
        }
    }

    #[test]
    fn times_go_between_the_canonical_form_and_a_pattern() {
        for (canonical, pattern, shown) in [
            ("14:30:00", "h:MM tt", "2:30 PM"),
            ("00:05:09", "h:MM:ss tt", "12:05:09 AM"),
            ("12:00:00", "hh:MM tt", "12:00 PM"),
            ("09:07:00", "HH:MM", "09:07"),
            ("23:59:59", "H.MM.ss", "23.59.59"),
        ] {
            assert_eq!(canonical_to_pattern(canonical, pattern), shown, "{canonical} in {pattern}");
            assert_eq!(pattern_to_canonical(shown, pattern).as_deref(), Some(canonical), "{shown} in {pattern}");
        }
        // Other canonical spellings read too: basic form, milliseconds, zones.
        for canonical in ["143000", "14:30", "14:30:00.250", "14:30:00Z", "14:30:00+01:00", "14:30:00-0500", "1430"] {
            assert_eq!(canonical_to_pattern(canonical, "h:MM tt"), "2:30 PM", "{canonical}");
        }
        // Typing is forgiving about case and the space before AM/PM.
        assert_eq!(pattern_to_canonical("2:30pm", "h:MM tt").as_deref(), Some("14:30:00"));
        assert_eq!(pattern_to_canonical("2:30 p", "h:MM tt").as_deref(), Some("14:30:00"));
        // Not times: left as they are, and not read.
        for text in ["", "soon", "25:00:00", "14:60", "2026-03-05"] {
            assert_eq!(canonical_to_pattern(text, "h:MM tt"), text, "{text}");
        }
        // A one-letter number takes one digit when the next number needs the other.
        for (text, pattern, canonical) in [
            ("905", "HMM", "09:05:00"),
            ("1430", "HMM", "14:30:00"),
            ("1430", "HHMM", "14:30:00"),
            ("9:05", "H:MM", "09:05:00"),
            ("959", "HM", "09:59:00"),
            ("230PM", "hMMtt", "14:30:00"),
        ] {
            assert_eq!(pattern_to_canonical(text, pattern).as_deref(), Some(canonical), "{text} in {pattern}");
        }
        // A data value is read canonically, whatever order the picture puts its fields in.
        assert_eq!(canonical_to_pattern("09:14:23", "HH:ss:MM"), "09:23:14");
        assert_eq!(pattern_to_canonical("09:23:14", "HH:ss:MM").as_deref(), Some("09:14:23"));
        for (text, pattern) in [("13:30 PM", "h:MM tt"), ("2:30", "h:MM tt"), ("24:00", "HH:MM"), ("2:30 PM extra", "h:MM tt")] {
            assert_eq!(pattern_to_canonical(text, pattern), None, "{text} in {pattern}");
        }
    }

    #[test]
    fn a_pattern_from_a_file_is_read_in_bounded_time_and_depth() {
        // Run where a hang or a stack overflow fails the test rather than stalling it.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // Repeated one-letter numbers once meant trying two widths each: some 2^31 ways here,
            // none of which reads the `x`.
            let repeated = pattern_to_canonical(&format!("{}x", "9".repeat(48)), &"HM".repeat(16));
            // A long run of literal text once meant a call per character.
            let colons = ":".repeat(200_000);
            let long = pattern_to_canonical(&format!("9{colons}05"), &format!("H{colons}MM"));
            let _ = tx.send((repeated, long));
        });
        let (repeated, long) = rx.recv_timeout(std::time::Duration::from_secs(20)).expect("reads in bounded time");
        assert_eq!(repeated, None, "a pattern with more than one hour isn't read");
        assert_eq!(long.as_deref(), Some("09:05:00"));
        for p in ["HH:MM:HH", "h:MM tt tt", "HH:MM:ss:s"] {
            assert_eq!(pattern_to_canonical("09:05:00", p), None, "{p}");
        }
        // Literal letters aren't numbers: one `S` or `m` beside the seconds and minutes is fine.
        assert_eq!(pattern_to_canonical("09m05S30", "HHmMMSss").as_deref(), Some("09:05:30"));
    }

    #[test]
    fn a_field_showing_its_data_time_keeps_that_data() {
        for (old, text) in [("14:30:00Z", "2:30 PM"), ("08:15:00.250", "8:15 AM"), ("14:30:45", "2:30 PM"), ("1430", "2:30 PM")] {
            assert!(shows_data_time(old, text, "h:MM tt"), "{old} as {text}");
        }
        // Changed, or not a canonical time in the data.
        for (old, text) in [("14:30:00", "2:31 PM"), ("9:05 PM", "9:05 PM"), ("", "")] {
            assert!(!shows_data_time(old, text, "h:MM tt"), "{old} as {text}");
        }
    }

    #[test]
    fn only_a_time_clause_alone_makes_a_time_field() {
        for p in ["time{h:MM A}", " time {HH:MM}", "time{HH:MM}|date{YYYY-MM-DD}", "time{k:MM}"] {
            assert!(is_time_picture(p), "{p}");
        }
        for p in ["time{HH:MM} date{YYYY-MM-DD}", "date{YYYY-MM-DD} time{HH:MM}", "date{YYYY-MM-DD}", "HH:MM", ""] {
            assert!(!is_time_picture(p), "{p}");
        }
    }
}
