//! Picture clauses that list alternatives (`date{YYYYMMDD}|date{YYMMDD}`): a date may be typed
//! by any of them, and is shown, and kept in the field, by the first.

use crate::data::{date_letters, iso_to_pattern, pattern_to_iso, template_field};
use crate::model::{Template, Ui};

/// The alternatives of a picture clause: its parts between `|`s that aren't inside braces or
/// quotes.
pub(crate) fn alternatives(picture: &str) -> impl Iterator<Item = &str> {
    let (mut depth, mut quoted) = (0usize, false);
    picture.split(move |c| {
        match c {
            '\'' => quoted = !quoted,
            '{' if !quoted => depth = depth.saturating_add(1),
            '}' if !quoted => depth = depth.saturating_sub(1),
            '|' if !quoted && depth == 0 => return true,
            _ => {}
        }
        false
    })
}

/// `text` typed into the date field at `som` by one of its edit picture's alternatives after the
/// first, written in the first, which the field shows and checks typed dates against (`261018`
/// becomes `20261018` for `date{YYYYMMDD}|date{YYMMDD}`). A pattern reads the text only when the
/// date it gives, written in that pattern, is the text again, and only date clauses count. `None`
/// when the field isn't a date field with alternatives, the first pattern reads the text, no
/// other does, or the first pattern can't hold the date (a two-digit year for 1901).
pub fn typed_date(tpl: &Template, som: &str, text: &str) -> Option<String> {
    let f = template_field(tpl, som)?;
    if f.ui != Ui::DateTimeEdit {
        return None;
    }
    let picture = f.picture.as_deref()?;
    let reads = |pattern: &str| pattern_to_iso(text, pattern).filter(|iso| iso_to_pattern(iso, pattern).eq_ignore_ascii_case(text.trim()));
    let mut alts = alternatives(picture);
    let first = date_letters(alts.next()?)?;
    if reads(&first).is_some() {
        return None;
    }
    // The first later date pattern that reads the text and gives a date the first pattern keeps:
    // written in the first, it must read back as the same date (a two-digit year can't hold 1901
    // or 1203), else the next pattern is tried.
    alts.filter_map(date_letters).find_map(|p| {
        let iso = reads(&p)?;
        let shown = iso_to_pattern(&iso, &first);
        (pattern_to_iso(&shown, &first).as_deref() == Some(iso.as_str())).then_some(shown)
    })
}

/// A date field uses the first alternative for layout and as the destination of edits.
/// Only take a bare pattern or a complete date clause, never the first braced part
/// of a compound picture or a different category with date-like letters.
pub(crate) fn first_date_body(picture: &str) -> Option<&str> {
    let clause = alternatives(picture).next()?.trim();
    let Some((head, body)) = clause.split_once('{') else { return Some(clause) };
    let (body, rest) = body.split_once('}')?;
    if !rest.is_empty() {
        return None;
    }
    let head = head.trim();
    let category = match head.split_once('(') {
        Some((category, qualifier)) => {
            let locale = qualifier.strip_suffix(')')?;
            if locale.is_empty() || locale.contains(['(', ')']) {
                return None;
            }
            category.trim()
        }
        None => head,
    };
    category.eq_ignore_ascii_case("date").then_some(body)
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
    fn laid_out_dates_match_the_first_complete_edit_clause() {
        let tpl = tpl_with_pictures(&[
            ("mixed", "YYYYMMDD|date{YYMMDD}"),
            ("bare", "DD/MM/YYYY|YYYYMMDD"),
            ("other", "text{DDMMYYYY}|date{YYMMDD}"),
            ("compound", "date{DDMMYYYY} time{HH:MM}"),
        ]);
        let data = crate::parse_datasets(
            "<datasets><data><form><mixed>2026-10-18</mixed><bare>2026-10-18</bare><other>2026-10-18</other><compound>2026-10-18</compound></form></data></datasets>",
        );
        let form = crate::layout(&tpl, data.as_ref()).unwrap();
        let value = |name| {
            form.pages[0].items.iter().find_map(|item| match item {
                crate::Item::Widget(w) if w.name == name => w.value.as_deref(),
                _ => None,
            })
        };
        assert_eq!(value("mixed"), typed_date(&tpl, "form[0].mixed[0]", "261018").as_deref());
        assert_eq!(value("bare"), Some("18/10/2026"));
        assert_eq!(value("other"), Some("2026-10-18"));
        assert_eq!(value("compound"), Some("2026-10-18"));
    }

    #[test]
    fn loaded_dates_a_two_digit_year_cannot_hold_keep_their_iso_form() {
        let tpl = tpl_with_pictures(&[("short", "YYMMDD|date{YYYYMMDD}"), ("braced", "date{YYMMDD}")]);
        let data = crate::parse_datasets("<datasets><data><form><short>1901-10-18</short><braced>2026-10-18</braced></form></data></datasets>");
        let form = crate::layout(&tpl, data.as_ref()).unwrap();
        let value = |name| {
            form.pages[0].items.iter().find_map(|item| match item {
                crate::Item::Widget(w) if w.name == name => w.value.as_deref(),
                _ => None,
            })
        };
        assert_eq!(value("short"), Some("1901-10-18"));
        assert_eq!(value("braced"), Some("261018"));
        assert_eq!(crate::formatted_value("YYMMDD|date{YYYYMMDD}", "1901-10-18"), None);
        assert_eq!(crate::formatted_value("YYMMDD|date{YYYYMMDD}", "2026-10-18").as_deref(), Some("261018"));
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
