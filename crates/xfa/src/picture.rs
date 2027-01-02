//! Picture clauses that list alternatives (`date{YYYYMMDD}|date{YYMMDD}`): a date or time may be typed
//! by any of them, and is shown, and kept in the field, by the first.

use crate::data::{date_letters, iso_to_pattern, pattern_to_iso, template_field};
use crate::layout::date_pattern;
use crate::model::{Template, Ui};

/// The alternatives of a picture clause: its parts between `|`s that aren't inside braces or
/// quotes.
pub(crate) fn alternatives(picture: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut quoted, mut start) = (0usize, false, 0);
    for (i, c) in picture.char_indices() {
        match c {
            '\'' => quoted = !quoted,
            '{' if !quoted => depth = depth.saturating_add(1),
            '}' if !quoted => depth = depth.saturating_sub(1),
            '|' if !quoted && depth == 0 => {
                out.extend(picture.get(start..i));
                start = i + 1;
            }
            _ => {}
        }
    }
    out.extend(picture.get(start..));
    out
}

/// A time typed through a later alternative, in the first time picture. Keep the
/// input when either reading is ambiguous or the first picture would lose precision.
fn typed_time(picture: &str, text: &str) -> Option<String> {
    use crate::data::{canonical_to_pattern, pattern_to_canonical, time_letters, time_pattern_is_ambiguous};
    // One picture space accepts an arbitrary whitespace run. Collapse each run
    // once so the length check below still bounds work across many alternatives.
    let mut compact = String::new();
    for word in text.split_whitespace() {
        if !compact.is_empty() {
            compact.push(' ');
        }
        compact.push_str(word);
    }
    let text = compact.as_str();
    let mut clauses = alternatives(picture).into_iter();
    let first = time_letters(clauses.next()?)?;
    if pattern_to_canonical(text, &first).is_some() {
        return None;
    }
    let (pattern, time) = clauses.filter_map(time_letters).find_map(|pattern| {
        // Only H/h, M and s can contribute an extra digit. Avoid scanning a long
        // input for each short alternative.
        if text.len() > pattern.len().saturating_add(3) {
            return None;
        }
        let time = pattern_to_canonical(text, &pattern)?;
        Some((pattern, time))
    })?;
    // Without a meridiem the parser assumes AM. A later clause must not
    // silently change a twelve-hour entry into a particular time of day.
    if (pattern.contains('h') && !pattern.contains('t')) || time_pattern_is_ambiguous(text, &pattern) {
        return None;
    }
    let shown = canonical_to_pattern(&time, &first);
    (pattern_to_canonical(&shown, &first).as_ref() == Some(&time) && !time_pattern_is_ambiguous(&shown, &first)).then_some(shown)
}

/// `text` typed into the date or time field at `som` by one of its edit picture's alternatives after the
/// first, written in the first, which the field shows and checks typed dates against (`261018`
/// becomes `20261018` for `date{YYYYMMDD}|date{YYMMDD}`). A pattern reads the text only when the
/// date it gives, written in that pattern, is the text again, and only date clauses count. `None`
/// when the field has no alternatives, the first pattern reads the text, no
/// other does, or the first pattern can't hold the date (a two-digit year for 1901).
/// Time fields accept only time clauses and require an unambiguous round trip.
pub fn typed_date(tpl: &Template, som: &str, text: &str) -> Option<String> {
    let f = template_field(tpl, som)?;
    if f.ui != Ui::DateTimeEdit {
        return None;
    }
    let picture = f.picture.as_deref()?;
    if !picture.contains('|') {
        return None;
    }
    if crate::data::is_time_field(f) {
        return typed_time(picture, text);
    }
    let reads = |pattern: &str| pattern_to_iso(text, pattern).filter(|iso| iso_to_pattern(iso, pattern).eq_ignore_ascii_case(text.trim()));
    let mut alts = alternatives(picture).into_iter();
    let first = alts.next().filter(|a| is_date_clause(a) && date_letters(a).is_some()).map(|a| date_pattern(Some(a)))?;
    if reads(&first).is_some() {
        return None;
    }
    // The first later date pattern that reads the text and gives a date the first pattern keeps:
    // written in the first, it must read back as the same date (a two-digit year can't hold 1901
    // or 1203), else the next pattern is tried.
    alts.filter(|a| is_date_clause(a)).filter_map(date_letters).find_map(|p| {
        let iso = reads(&p)?;
        let shown = iso_to_pattern(&iso, &first);
        (pattern_to_iso(&shown, &first).as_deref() == Some(iso.as_str())).then_some(shown)
    })
}

/// Whether picture clause `clause` is a date pattern: a `date{…}` clause (with or without a
/// locale, `date(en_US){…}`), or a bare pattern, which a date field reads as a date. A clause of
/// another category (`text{…}`, `num{…}`, `time{…}`) is not, whatever its letters.
fn is_date_clause(clause: &str) -> bool {
    let clause = clause.trim();
    // date_letters reads only the first braced pattern. A compound picture must
    // neither accept a partial input nor become the destination of a rewrite.
    let Some((head, body)) = clause.split_once('{') else { return true };
    if !body.split_once('}').is_some_and(|(_, rest)| rest.is_empty()) {
        return false;
    }
    let head = head.trim();
    match head.split_once('(') {
        Some((category, qualifier)) => {
            category.trim().eq_ignore_ascii_case("date")
                && qualifier.strip_suffix(')').is_some_and(|locale| !locale.is_empty() && !locale.contains(['(', ')']))
        }
        None => head.eq_ignore_ascii_case("date"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tpl_with_pictures(fields: &[(&str, &str)]) -> Template {
        let mut body = String::new();
        for (name, pic) in fields {
            body.push_str(&format!(
                "<field name=\"{name}\" w=\"2in\" h=\"0.3in\"><ui><dateTimeEdit/><picture>{pic}</picture></ui><value><date/></value></field>"
            ));
        }
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <xdp:xdp xmlns:xdp=\"http://ns.adobe.com/xdp/\">\
             <template xmlns=\"http://www.xfa.org/schema/xfa-template/3.3/\">\
             <subform name=\"form\" layout=\"tb\">\
             <pageSet><pageArea name=\"front\"><contentArea x=\"0.5in\" y=\"0.5in\" w=\"7.5in\" h=\"10in\"/><medium short=\"8.5in\" long=\"11in\"/></pageArea></pageSet>\
             {body}\
             </subform></template></xdp:xdp>"
        );
        crate::parse(&xml).expect("valid template").0
    }

    #[test]
    fn alternate_time_input_keeps_the_clock_in_the_first_edit_picture() {
        let tpl = tpl_with_pictures(&[
            ("start", "time{HH:MM:SS}|time{h:MM A}|time{HHMMSS}"),
            ("finish", "time{h:MM A}|time{HH:MM:SS}"),
            ("mixed", "time{HH:MM}|text{HHMM}|date{YYYYMMDD}"),
            ("ambiguous", "time{HH:MM}|time{HM}"),
            ("no_period", "time{HHMM}|time{h:MM}"),
        ]);
        let typed = |name: &str, value: &str| typed_date(&tpl, &format!("form[0].{name}[0]"), value);
        assert_eq!(typed("start", "9:05 pm").as_deref(), Some("21:05:00"));
        assert_eq!(typed("start", "9:05       pm").as_deref(), Some("21:05:00"));
        assert_eq!(typed("no_period", "12:30"), None, "noon or midnight");
        assert_eq!(typed("start", "000107").as_deref(), Some("00:01:07"));
        assert_eq!(typed("finish", "00:15:00").as_deref(), Some("12:15 AM"));
        assert_eq!(typed("finish", "00:15:42"), None, "the first picture would drop seconds");
        assert_eq!(typed("start", "21:05:00"), None, "already in the first picture");
        assert_eq!(typed("start", "25:61 PM"), None);
        assert_eq!(typed("mixed", "0905"), None);
        assert_eq!(typed("ambiguous", "111"), None, "1:11 or 11:01");
    }

    #[test]
    fn typed_date_reads_bare_first_alternative_instead_of_whole_picture_or_later_braces() {
        let tpl = tpl_with_pictures(&[("bare", "YYYYMMDD|YYMMDD"), ("mixed", "YYYYMMDD|date{YYMMDD}")]);
        assert_eq!(typed_date(&tpl, "form[0].bare[0]", "261018").as_deref(), Some("20261018"));
        assert_eq!(typed_date(&tpl, "form[0].bare[0]", "20261018"), None);
        assert_eq!(typed_date(&tpl, "form[0].mixed[0]", "261018").as_deref(), Some("20261018"));
        assert_eq!(typed_date(&tpl, "form[0].mixed[0]", "20261018"), None);
    }

    #[test]
    fn typed_date_requires_the_whole_alternative_to_be_a_date() {
        let tpl = tpl_with_pictures(&[
            ("first", "date{YYYYMMDD} time{HH:MM}|date{YYMMDD}"),
            ("later", "date{YYYYMMDD}|date{YYMMDD} time{HH:MM}"),
            ("suffix", "date{YYYYMMDD}|date{YYMMDD}' due'"),
            ("qualified", "date(en_US){YYYYMMDD} | date{YYMMDD}"),
        ]);
        for name in ["first", "later", "suffix"] {
            assert_eq!(typed_date(&tpl, &format!("form[0].{name}[0]"), "261018"), None, "{name}");
        }
        assert_eq!(typed_date(&tpl, "form[0].qualified[0]", "261018").as_deref(), Some("20261018"));
    }

    #[test]
    fn typed_date_rejects_non_date_or_unreadable_first_alternative() {
        let tpl = tpl_with_pictures(&[
            ("text_first", "text{YYYYMMDD}|date{YYMMDD}"),
            ("num_first", "num{99999999}|date{YYMMDD}"),
            ("datetime_first", "date{YYYY-MM-DD HH:MM}|date{YYMMDD}"),
        ]);
        assert_eq!(typed_date(&tpl, "form[0].text_first[0]", "261018"), None);
        assert_eq!(typed_date(&tpl, "form[0].num_first[0]", "261018"), None);
        assert_eq!(typed_date(&tpl, "form[0].datetime_first[0]", "261018"), None);
    }
}
