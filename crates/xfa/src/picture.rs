//! Picture clauses that list alternatives (`date{YYYYMMDD}|date{YYMMDD}`): a date may be typed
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

/// `text` typed into the date field at `som` by one of its edit picture's alternatives after the
/// first, written in the first, which the field shows and checks typed dates against (`261018`
/// becomes `20261018` for `date{YYYYMMDD}|date{YYMMDD}`). A pattern reads the text only when the
/// date it gives, written in that pattern, is the text again, and only date clauses count. `None`
/// when the field isn't a date field, the first pattern reads the text unchanged, no
/// other does, or the first pattern can't hold the date (a two-digit year for 1901).
pub fn typed_date(tpl: &Template, som: &str, text: &str) -> Option<String> {
    let f = template_field(tpl, som)?;
    if f.ui != Ui::DateTimeEdit {
        return None;
    }
    let picture = f.picture.as_deref()?;
    let reads = |clause: &str, pattern: &str| {
        // British medium dates accept both spellings, while the shared month
        // formatter uses Sep. Keep every other part of the round trip strict.
        let mut input = std::borrow::Cow::Borrowed(text.trim());
        if predefined_date(clause) == Some("d mmm yyyy")
            && let Some((day, rest)) = text.trim().split_once(' ')
            && let Some((month, year)) = rest.split_once(' ')
            && month.eq_ignore_ascii_case("Sept")
        {
            input = std::borrow::Cow::Owned(format!("{day} Sep {year}"));
        }
        let iso = pattern_to_iso(&input, pattern)?;
        (iso_to_pattern(&iso, pattern).eq_ignore_ascii_case(&input)
            && (predefined_date(clause).is_none() || iso.parse::<chrono::NaiveDate>().is_ok()))
        .then_some((iso, input))
    };
    let mut alts = alternatives(picture).into_iter();
    let clause = alts.next().filter(|a| is_date_clause(a) && date_letters(a).is_some())?;
    let first = date_pattern(Some(clause));
    if let Some((_, input)) = reads(clause, &first) {
        // Keep the accepted spelling for the shared parser used when saving.
        return (input != text.trim()).then(|| input.into_owned());
    }
    // The first later date pattern that reads the text and gives a date the first pattern keeps:
    // written in the first, it must read back as the same date (a two-digit year can't hold 1901
    // or 1203), else the next pattern is tried.
    alts.filter(|a| is_date_clause(a)).find_map(|a| {
        let (iso, _) = reads(a, &date_letters(a)?)?;
        if predefined_date(clause).is_some() && iso.parse::<chrono::NaiveDate>().is_err() {
            return None;
        }
        let shown = iso_to_pattern(&iso, &first);
        (pattern_to_iso(&shown, &first).as_deref() == Some(iso.as_str())).then_some(shown)
    })
}

/// Predefined British English dates use the existing English month and weekday
/// names. Keep the four-digit year even in the numeric short form.
pub(crate) fn predefined_date(clause: &str) -> Option<&'static str> {
    match clause.trim().strip_prefix("date.")?.strip_suffix("(en_GB){}")? {
        "short" => Some("dd/mm/yyyy"),
        "medium" | "default" => Some("d mmm yyyy"),
        "long" => Some("d mmmm yyyy"),
        "full" => Some("dddd, d mmmm yyyy"),
        _ => None,
    }
}

/// Whether picture clause `clause` is a date pattern: a `date{…}` clause (with or without a
/// locale, `date(en_US){…}`), or a bare pattern, which a date field reads as a date. A clause of
/// another category (`text{…}`, `num{…}`, `time{…}`) is not, whatever its letters.
fn is_date_clause(clause: &str) -> bool {
    let clause = clause.trim();
    if predefined_date(clause).is_some() {
        return true;
    }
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
    fn british_date_styles_work_for_script_display_and_alternate_edits() {
        for (style, expected) in
            [("short", "01/07/2006"), ("medium", "1 Jul 2006"), ("default", "1 Jul 2006"), ("long", "1 July 2006"), ("full", "Saturday, 1 July 2006")]
        {
            let picture = format!("date.{style}(en_GB){{}}");
            assert_eq!(crate::formatted_value(&picture, "2006-07-01").as_deref(), Some(expected));
            let tpl = tpl_with_pictures(&[("in", &format!("date{{YYYYMMDD}}|{picture}")), ("out", &format!("{picture}|date{{YYYYMMDD}}"))]);
            assert_eq!(typed_date(&tpl, "form[0].in[0]", expected).as_deref(), Some("20060701"));
            assert_eq!(typed_date(&tpl, "form[0].out[0]", "20060701").as_deref(), Some(expected));
        }
        for style in ["medium", "default"] {
            let picture = format!("date.{style}(en_GB){{}}");
            let tpl = tpl_with_pictures(&[("in", &format!("date{{YYYYMMDD}}|{picture}")), ("out", &format!("{picture}|date{{YYYYMMDD}}"))]);
            assert_eq!(typed_date(&tpl, "form[0].out[0]", "1 Sept 2006").as_deref(), Some("1 Sep 2006"));
            assert_eq!(typed_date(&tpl, "form[0].out[0]", "1 Sep 2006"), None);
            assert_eq!(typed_date(&tpl, "form[0].out[0]", "31 Sept 2006"), None);
            for input in ["1 Sep 2006", "1 Sept 2006"] {
                assert_eq!(typed_date(&tpl, "form[0].in[0]", input).as_deref(), Some("20060901"));
            }
            assert_eq!(typed_date(&tpl, "form[0].in[0]", "31 Sept 2006"), None);
        }
        for invalid in ["2006-02-31", "1900-02-29", "2006-04-31"] {
            assert_eq!(crate::formatted_value("date.full(en_GB){}", invalid), None);
        }
        assert!(crate::formatted_value("date.full(en_GB){}", "2000-02-29").is_some());
        for bad in ["date.long(xx_XX){}", "date.long(en_GB){} time{HH:MM}", "date.other(en_GB){}"] {
            assert_eq!(crate::formatted_value(bad, "2006-07-01"), None, "{bad}");
        }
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
