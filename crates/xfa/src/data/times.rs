//! XFA time fields (#8411): a time picture clause as an Acrobat time pattern, and a time of day
//! between its canonical form (`HH:MM:SS`, XFA 3.3 "Canonical Format", p. 1046) and the
//! widget or bind picture.

use super::{Field, Template, template_field};
use crate::model::Ui;
use pdfcraft_model::time_picture::time_tokens;
pub(crate) use pdfcraft_model::time_picture::{pattern_to_canonical, time_pattern_is_ambiguous};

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

/// Whether `f` holds a time of day: a date-time widget whose value is a `<time/>` or whose edit,
/// display or data picture is a time picture.
pub(crate) fn is_time_field(f: &Field) -> bool {
    let time_picture = |p: &Option<String>| p.as_deref().is_some_and(is_time_picture);
    f.ui == Ui::DateTimeEdit && (f.time || time_picture(&f.picture) || time_picture(&f.display_picture) || time_picture(&f.data_picture))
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

/// The pattern shown outside editing: the display picture, else the field's edit pattern.
pub(crate) fn time_display_pattern(f: &Field) -> String {
    f.display_picture.as_deref().and_then(time_letters).unwrap_or_else(|| time_pattern(f))
}

/// The supported time pattern used in a field's data. Without AM/PM a twelve-hour clock cannot
/// represent the full day, so keep canonical times for such a bind picture.
pub(crate) fn data_time_letters(f: &Field) -> Option<String> {
    if !is_time_field(f) {
        return None;
    }
    let pattern = f.data_picture.as_deref().and_then(time_letters)?;
    (!pattern.contains('h') || pattern.contains("tt")).then_some(pattern)
}

/// The data pattern of the field at `som`, if the template declares one this supports.
pub(super) fn data_time_pattern(tpl: Option<&Template>, som: &str) -> Option<String> {
    tpl.and_then(|t| template_field(t, som)).and_then(data_time_letters)
}

/// Convert from the data picture to canonical form. A canonical fallback or unmatched text is
/// kept as supplied. The data picture comes first, since its components may have a different order.
pub(crate) fn data_to_time(value: &str, data_pattern: Option<&str>) -> String {
    data_pattern.and_then(|p| pattern_to_canonical(value, p)).unwrap_or_else(|| value.to_string())
}

/// Write a canonical time in the data picture when it can be read back unchanged. As with dates,
/// preserve a canonical fallback when a picture drops part of the value. Fractions and zones not
/// supported by these pictures are kept in the canonical value.
pub(crate) fn time_to_data(value: &str, data_pattern: Option<&str>) -> String {
    let Some(pattern) = data_pattern else { return value.to_string() };
    let Some((h, m, s)) = read_canonical(value) else { return value.to_string() };
    if value.contains(['.', '+', '-']) || value.trim().ends_with('Z') {
        return value.to_string();
    }
    let canonical = format!("{h:02}:{m:02}:{s:02}");
    let written = canonical_to_pattern(&canonical, pattern);
    if pattern_to_canonical(&written, pattern).as_deref() == Some(canonical.as_str()) && !time_pattern_is_ambiguous(&written, pattern) {
        written
    } else {
        value.to_string()
    }
}

/// A script assignment to a supported bound time field, as (edit-picture text, data-picture
/// text). XFA raw values are canonical; also accept a value supplied in the edit or bind picture.
pub fn bound_time_script_value(tpl: &Template, som: &str, value: &str) -> Option<(String, String)> {
    let f = template_field(tpl, som)?;
    let binding = data_time_letters(f)?;
    let editing = time_pattern(f);
    let canonical = if read_canonical(value).is_some() {
        value.to_string()
    } else {
        pattern_to_canonical(value, &editing).or_else(|| pattern_to_canonical(value, &binding)).unwrap_or_else(|| value.to_string())
    };
    Some((canonical_to_pattern(&canonical, &editing), time_to_data(&canonical, Some(&binding))))
}

/// A template time's default in its data picture, including seconds hidden by its edit picture.
pub(crate) fn bound_time_default_of(f: &Field) -> Option<String> {
    let pattern = data_time_letters(f)?;
    Some(time_to_data(&f.value.plain().unwrap_or_default(), Some(&pattern)))
}

/// The value that resetting a time field with a supported bind picture restores in the data.
pub fn bound_time_default(tpl: &Template, som: &str) -> Option<String> {
    template_field(tpl, som).and_then(bound_time_default_of)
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
    let t = t.split_once('.').map_or(t, |(time, ms)| if ms.len() == 3 && ms.chars().all(|c| c.is_ascii_digit()) { time } else { "" });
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
/// (p. 156). The input here is canonical regardless of the order of the picture's components.
pub(crate) fn canonical_to_pattern(canonical: &str, pattern: &str) -> String {
    let Some((h, m, s)) = read_canonical(canonical) else { return canonical.to_string() };
    let h12 = if h % 12 == 0 { 12 } else { h % 12 };
    let mut out = String::new();
    let tokens = time_tokens(pattern);
    let numeric = |t: &str| matches!(t, "H" | "HH" | "h" | "hh" | "M" | "MM" | "s" | "ss");
    for (i, t) in tokens.iter().enumerate() {
        // Adjacent variable-width components otherwise have ambiguous boundaries: for
        // example 1:11 as HM would become 111, which the reader takes as 11:01.
        let adjacent = i.checked_sub(1).and_then(|j| tokens.get(j)).is_some_and(|t| numeric(t)) || tokens.get(i + 1).is_some_and(|t| numeric(t));
        match t.as_str() {
            "HH" => out.push_str(&format!("{h:02}")),
            "H" if adjacent => out.push_str(&format!("{h:02}")),
            "H" => out.push_str(&h.to_string()),
            "hh" => out.push_str(&format!("{h12:02}")),
            "h" if adjacent => out.push_str(&format!("{h12:02}")),
            "h" => out.push_str(&h12.to_string()),
            "MM" => out.push_str(&format!("{m:02}")),
            "M" if adjacent => out.push_str(&format!("{m:02}")),
            "M" => out.push_str(&m.to_string()),
            "ss" => out.push_str(&format!("{s:02}")),
            "s" if adjacent => out.push_str(&format!("{s:02}")),
            "s" => out.push_str(&s.to_string()),
            "tt" => out.push_str(if h < 12 { "AM" } else { "PM" }),
            "t" => out.push_str(if h < 12 { "A" } else { "P" }),
            lit => out.push_str(lit),
        }
    }
    out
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
        // The general pattern parser accepts these literals, but XFA picture conversion does not
        // emit them as widget formats: unsupported pictures fall back to the canonical pattern.
        assert_eq!(pattern_to_canonical("09m05S30", "HHmMMSss").as_deref(), Some("09:05:30"));
        assert_eq!(time_letters("time{HHmMMSss}"), None);
        let unsupported = Field { picture: Some("time{HHmMMSss}".into()), ..Field::default() };
        assert_eq!(time_pattern(&unsupported), CANONICAL_TIME);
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
        for text in ["14:30:00.2", "14:30:00.25", "14:30:00.2500", "14:30:00.é00"] {
            assert_eq!(canonical_to_pattern(text, "h:MM tt"), text, "invalid fraction stays as text");
        }
        // Adjacent short tokens must not change the meaning on a later read.
        for (canonical, pattern, shown) in [("01:11:00", "HM", "0111"), ("11:01:00", "HM", "1101"), ("09:05:07", "HMs", "090507")] {
            assert_eq!(canonical_to_pattern(canonical, pattern), shown);
            assert_eq!(pattern_to_canonical(shown, pattern).as_deref(), Some(canonical));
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
    fn time_bind_pictures_preserve_precision_and_unrecognized_data() {
        let field = Field { ui: Ui::DateTimeEdit, data_picture: Some("time{MM-HH-SS}".into()), ..Field::default() };
        assert!(is_time_field(&field));
        let binding = data_time_letters(&field).unwrap();
        assert_eq!(data_to_time("15-08-45", Some(&binding)), "08:15:45");
        assert_eq!(time_to_data("08:15:45", Some(&binding)), "15-08-45");
        assert_eq!(data_to_time("not a time", Some(&binding)), "not a time");
        assert_eq!(time_to_data("not a time", Some(&binding)), "not a time");
        assert_eq!(time_to_data("09:05:00", Some("HH:MM")), "09:05");
        assert_eq!(time_to_data("09:05:12", Some("HH:MM")), "09:05:12", "the bind picture omits seconds");
        assert_eq!(data_to_time("09:05:12", Some("HH:MM")), "09:05:12");
        assert_eq!(time_to_data("09:05:12.250", Some(&binding)), "09:05:12.250", "the bind picture omits fractions");
        assert_eq!(time_to_data("09:05:12Z", Some(&binding)), "09:05:12Z", "the bind picture omits the zone");
        assert_eq!(time_to_data("09:05:12Z ", Some(&binding)), "09:05:12Z ");
        let without_meridiem = Field { data_picture: Some("time{hh:MM}".into()), ..field };
        assert!(data_time_letters(&without_meridiem).is_none());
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
