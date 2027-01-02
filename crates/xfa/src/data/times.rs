//! XFA time fields (#8411): a time picture clause as an Acrobat time pattern, and a time of day
//! between its canonical form in the data (`HH:MM:SS`, XFA 3.3 "Canonical Format", p. 1046) and
//! that pattern.

use super::Field;
use crate::model::Ui;
use pdfcraft_model::time_picture::time_tokens;
pub(crate) use pdfcraft_model::time_picture::{pattern_to_canonical, time_pattern_is_ambiguous};

/// The pattern a time field without a time picture shows and is typed in: the canonical form.
pub(crate) const CANONICAL_TIME: &str = "HH:MM:ss";

/// A standalone time clause and its optional explicit locale (XFA 3.3, pp. 1153–1155).
/// Recognize the time category even when its symbols need a fallback in the editor.
fn time_clause(picture: &str) -> Option<(Option<&str>, &str)> {
    let first = crate::picture::alternatives(picture).into_iter().next()?;
    let (qualifier, body) = first.trim().strip_prefix("time")?.split_once('{')?;
    let locale = match qualifier.trim() {
        "" => None,
        q => {
            let code = q.strip_prefix('(')?.strip_suffix(')')?;
            if code.split('_').any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric())) {
                return None;
            }
            Some(code)
        }
    };
    let (body, rest) = body.split_once('}')?;
    rest.trim().is_empty().then_some((locale, body))
}

/// The Acrobat time pattern (`AFTime_FormatEx` letters: `h`/`hh` and `H`/`HH` hours, `M`/`MM`
/// minutes, `s`/`ss` seconds, `tt` AM or PM) of an XFA time picture clause such as
/// `time{h:MM A}` (XFA 3.3, "Time Pictures", pp. 1173–1174), or `None` when it isn't one or has
/// a symbol this doesn't read (`k`, `K`, `FFF`, zones, quoted text).
pub(crate) fn time_letters(picture: &str) -> Option<String> {
    // Of several alternatives, the first: the one a field shows and keeps its value in.
    let (locale, inner) = time_clause(picture)?;
    // Numeric components use the separators written in the picture. The widget only
    // knows English AM/PM, so never substitute those for another locale's markers.
    if inner.contains('A') && locale.is_some_and(|code| !matches!(code, "en" | "en_US")) {
        return None;
    }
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
    time_clause(picture).is_some()
}

/// The pattern a time field is typed in: its edit picture's, else its display picture's, else
/// the canonical one.
pub(crate) fn time_pattern(f: &Field) -> String {
    [&f.picture, &f.display_picture].into_iter().find_map(|p| p.as_deref().and_then(time_letters)).unwrap_or_else(|| CANONICAL_TIME.to_string())
}

/// The picture clause a time field shows its value in, as scripts read it: its display picture
/// when that is one this reads, else the picture it is typed in, else the canonical form. It is
/// the pattern the page draws (see `time_pattern`), as a clause `formatted_value` takes.
pub(crate) fn time_display_picture(f: &Field) -> String {
    [&f.display_picture, &f.picture]
        .into_iter()
        .find_map(|p| p.as_deref().filter(|p| time_letters(p).is_some()))
        .map_or_else(|| "time{HH:MM:SS}".to_string(), str::to_string)
}

/// Zone following a canonical clock (XFA 3.3 p. 1046). Only one designator is allowed.
fn valid_zone(zone: &str) -> bool {
    if zone == "Z" {
        return true;
    }
    let Some(offset) = zone.strip_prefix(['+', '-']) else { return false };
    // Digits only, with at most one colon between hours and minutes.
    let digits = match offset.split_once(':') {
        Some((h, m)) if h.len() == 2 && m.len() == 2 => format!("{h}{m}"),
        Some(_) => return false,
        None => offset.to_string(),
    };
    if !matches!(digits.len(), 2 | 4) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let (hours, minutes) = digits.split_at(2);
    hours <= "23" && (minutes.is_empty() || minutes <= "59")
}

/// A canonical time (`HH:MM:SS`, `HH:MM`, `HH`, their basic forms `HHMMSS` and `HHMM`) as
/// hours, minutes and seconds. Only a complete clock may carry milliseconds or a zone.
fn read_canonical(text: &str) -> Option<(u32, u32, u32)> {
    let text = text.trim();
    if text.len() > "HH:MM:SS.FFF+HH:MM".len() {
        return None;
    }
    let clock = match text.find(['Z', '+', '-']) {
        Some(at) if valid_zone(&text[at..]) => &text[..at],
        Some(_) => return None,
        None => text,
    };
    let t = match clock.split_once('.') {
        Some((time, ms)) if ms.len() == 3 && ms.bytes().all(|b| b.is_ascii_digit()) => time,
        Some(_) => return None,
        None => clock,
    };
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
    if t.len() != text.len() && parts.len() != 3 {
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

/// A local date-time displayed using two explicit picture clauses (XFA 3.3, p. 1157).
/// Keep both parts together: a single date or time pattern would discard half the value.
pub(crate) struct DateTimePicture {
    date: String,
    time: String,
    between: String,
    time_first: bool,
}

impl DateTimePicture {
    pub(crate) fn parse(picture: &str) -> Option<Self> {
        let first = picture.split('|').next()?.trim();
        let (left, rest) = first.split_at(first.find('}')? + 1);
        let right = rest.trim_start();
        let time_first = left.starts_with("time");
        let (date, time) = if time_first { (right, left) } else { (left, right) };
        let body = date.strip_prefix("date{")?.strip_suffix('}')?;
        // date_letters maps weekday E to d. It must not become a day of the month.
        if body.contains(['{', '}', 'E']) || !body.contains(['Y', 'M', 'D']) {
            return None;
        }
        let date = super::date_letters(body)?;
        if !super::date_tokens(&date)
            .iter()
            .all(|t| !t.chars().any(|c| c.is_ascii_alphabetic()) || matches!(t.as_str(), "yyyy" | "yy" | "m" | "mm" | "d" | "dd"))
        {
            return None;
        }
        Some(Self { date, time: time_letters(time)?, between: rest.strip_suffix(right)?.to_owned(), time_first })
    }

    /// The canonical input may use basic or extended notation. Do not lose zone
    /// information or reformat a partial or invalid timestamp as a complete one.
    pub(crate) fn show(&self, raw: &str) -> Option<String> {
        let (date, time) = raw.split_once('T')?;
        let format = match date.len() {
            8 => "%Y%m%d",
            10 => "%Y-%m-%d",
            _ => return None,
        };
        let day = chrono::NaiveDate::parse_from_str(date, format).ok()?;
        if day.format(format).to_string() != date || !time.bytes().all(|b| b.is_ascii_digit() || b == b':') {
            return None;
        }
        read_canonical(time)?;
        let date = super::iso_to_pattern(&day.to_string(), &self.date);
        let time = canonical_to_pattern(time, &self.time);
        Some(if self.time_first { format!("{time}{}{date}", self.between) } else { format!("{date}{}{time}", self.between) })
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
    fn invalid_time_suffixes_stay_visible_and_do_not_match_a_formatted_time() {
        let pattern = "h:MM tt";
        for value in [
            "14:30:00+24:00",
            "14:30:00-0160",
            "14:30:00+0:100",
            "14:30:00+01:",
            "14:30:00-01Z",
            "14:30:00+01:00Z",
            "14:30:00+１２",
            "14:30.123",
            "14:30Z",
            "1430+01",
        ] {
            assert_eq!(canonical_to_pattern(value, pattern), value);
            assert!(!shows_data_time(value, "2:30 PM", pattern), "{value}");
        }
        for value in ["14:30", "143000.123Z", "143000-0130", "14:30:00.250+01:30", "14:30:00-01"] {
            assert!(shows_data_time(value, "2:30 PM", pattern), "{value}");
        }
    }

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
    fn qualified_time_pictures_keep_their_edit_and_display_patterns() {
        let field = Field {
            ui: Ui::DateTimeEdit,
            picture: Some("time(fr_FR){HH.MM.SS}|time{HHMM}".into()),
            display_picture: Some("time(en_US){h:MM A}".into()),
            ..Default::default()
        };
        assert!(is_time_field(&field));
        let edit = time_pattern(&field);
        let canonical = pattern_to_canonical("14.03.05", &edit).unwrap();
        let display = time_letters(field.display_picture.as_deref().unwrap()).unwrap();
        assert_eq!(canonical_to_pattern(&canonical, &display), "2:03 PM");
        assert_eq!(time_letters("time(ja_JP){h:MM A}"), None, "no localized meridiem available");
        for bad in ["time(){HH:MM}", "time(fr_FR{HH:MM}", "time(fr_FR){HH:MM} date{YYYY}"] {
            assert!(!is_time_picture(bad), "{bad}");
            assert_eq!(time_letters(bad), None);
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
