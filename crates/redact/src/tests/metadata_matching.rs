//! #2539 review (second round): spellings of the removed text the metadata check has to match.

use super::*;

fn dc_title(title: &str) -> String {
    format!(r#"<rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>{title}</dc:title></rdf:Description>"#)
}

/// A tracked heading, its letters spread by `TJ` numbers rather than character spacing, is
/// collected as "B L U E F I N": its letters and digits still match `/Title (Bluefin)` and the
/// XMP title, while `/Producer` stays.
#[test]
fn a_heading_tracked_with_tj_numbers_matches_the_metadata() {
    let content = b"BT /F1 10 Tf 10 100 Td [(B) -300 (L) -300 (U) -300 (E) -300 (F) -300 (I) -300 (N)] TJ ET";
    let mut doc = with_metadata(content, "<< /Title (Bluefin) /Producer (Test) >>", &dc_title("Bluefin"));
    mark(&mut doc, 0, &[[5.0, 95.0, 200.0, 110.0]], "");
    let r = apply(&mut doc, None).unwrap();
    assert_eq!(r.glyphs, 7, "{r:?}");
    assert_eq!(info_keys(&doc), ["Producer"], "{r:?}");
    assert!(!has_xmp(&doc), "the XMP title named it");
    assert_eq!(r.metadata, 2, "{r:?}");
}

/// A value that spells the removed word with a space or a hyphen in it still holds it: "Blue fin"
/// and "BLUE-FIN" go when "BLUEFIN" is redacted, while "Bluefish", which only shares letters
/// with it, stays.
#[test]
fn a_value_spaced_or_hyphenated_otherwise_matches() {
    let info = "<< /Title (Blue fin) /Keywords (tuna, BLUE-FIN) /Subject (Bluefish) /Producer (Test) >>";
    let mut doc = with_metadata(b"BT /F1 10 Tf 10 100 Td (Codename BLUEFIN report) Tj ET", info, &dc_title("Blue Fin"));
    // "BLUEFIN" spans x 55-90.
    mark(&mut doc, 0, &[[55.0, 95.0, 90.0, 110.0]], "");
    let r = apply(&mut doc, None).unwrap();
    assert_eq!(info_keys(&doc), ["Subject", "Producer"], "{r:?}");
    assert!(!has_xmp(&doc), "the XMP title spelled it with a space");
    assert_eq!(r.metadata, 3, "{r:?}");
}

/// `s` as a UTF-16BE text string in hex, byte order mark first.
fn utf16be(s: &str) -> String {
    format!("<FEFF{}>", s.encode_utf16().map(|u| format!("{u:04X}")).collect::<String>())
}

/// The removed text and the metadata are compared after Unicode compatibility normalization
/// (NFKC) and lower case on both sides: a decomposed "Müller" (u + U+0308) in a UTF-16BE `/Title`
/// matches the composed one removed from the page, a "ﬁ" ligature from a `ToUnicode` map matches
/// "fi", and full-width letters match their ASCII forms.
#[test]
fn unicode_forms_of_the_removed_text_match() {
    let info = format!(
        "<< /Title {} /Subject (Finance plan) /Keywords {} /Author (Ada Lovelace) /Producer (Test) >>",
        utf16be("Mu\u{308}ller"),
        utf16be("\u{FF22}\u{FF2C}\u{FF35}\u{FF25}\u{FF26}\u{FF29}\u{FF2E}")
    );
    let mut doc = with_metadata(b"BT /F1 10 Tf 10 100 Td (x) Tj ET", &info, "");
    let removed = ["M\u{FC}ller".to_string(), "\u{FB01}nance".to_string(), "Bluefin".to_string()];
    let n = metadata::scrub_within(&mut doc, &removed, true, 1 << 28).unwrap().removed;
    assert_eq!(info_keys(&doc), ["Author", "Producer"]);
    assert_eq!(n, 3);
}

/// The signs inside a word of an Indic or Thai script (a virama, a nukta, a tone mark, or a
/// zero-width joiner) don't end it: a title with one of the removed words goes, as it does for
/// "Smith" of "John Smith", and one that only shares a piece of a word stays.
#[test]
fn a_word_with_signs_inside_it_is_one_word() {
    let left = |removed: &str, title: &str, subject: &str| {
        let info = format!("<< /Title {} /Subject {} /Producer (Test) >>", utf16be(title), utf16be(subject));
        let mut doc = with_metadata(b"BT /F1 10 Tf 10 100 Td (x) Tj ET", &info, "");
        metadata::scrub_within(&mut doc, &[removed.into()], true, 1 << 28).unwrap();
        info_keys(&doc)
    };
    assert_eq!(left("John Smith", "Report on Smith", "Annual report"), ["Subject", "Producer"], "plain letters");
    assert_eq!(left("राजेश शर्मा", "शर्मा की रिपोर्ट", "वार्षिक रिपोर्ट"), ["Subject", "Producer"], "virama");
    assert_eq!(left("राजेश ख़ान", "ख़ान की रिपोर्ट", "वार्षिक रिपोर्ट"), ["Subject", "Producer"], "nukta");
    assert_eq!(left("ตั้ม แก้ว", "รายงานของแก้ว", "รายงานประจำปี"), ["Subject", "Producer"], "tone mark");
    assert_eq!(left("पुणे दर्\u{200D}या", "दर्\u{200D}या की सूची", "वार्षिक सूची"), ["Subject", "Producer"], "zero-width joiner");
    // A piece of a word after a virama, nukta, tone mark, or joiner is not a word of it.
    assert_eq!(left("कर्मचारी सूची", "कर्मचारी", "मचारी"), ["Subject", "Producer"], "a piece after virama");
    assert_eq!(left("नज़रिया सूची", "नज़रिया की रिपोर्ट", "रिया"), ["Subject", "Producer"], "a piece after nukta");
    assert_eq!(left("ห้องสมุด กลาง", "รายงานห้องสมุด", "องสมุด"), ["Subject", "Producer"], "a piece after tone mark");
    assert_eq!(left("वर्\u{200D}हाड सूची", "वर्\u{200D}हाड", "हाड"), ["Subject", "Producer"], "a piece after joiner");
}

/// Unlike the joiner (U+200D) and combining marks, a zero-width non-joiner (U+200C) separates
/// parts of a compound name in Persian and other Arabic-script text: redacting the compound name
/// still scrubs each component on its own (standalone or inside a title), while a partial tail
/// of a component stays.
#[test]
fn a_zero_width_non_joiner_still_separates_word_parts() {
    let left = |removed: &str, title: &str, subject: &str| {
        let info = format!("<< /Title {} /Subject {} /Producer (Test) >>", utf16be(title), utf16be(subject));
        let mut doc = with_metadata(b"BT /F1 10 Tf 10 100 Td (x) Tj ET", &info, "");
        metadata::scrub_within(&mut doc, &[removed.into()], true, 1 << 28).unwrap();
        info_keys(&doc)
    };
    let name = "علی\u{200C}اکبر رضایی";
    assert_eq!(left(name, "اکبر", "گزارش سالانه"), ["Subject", "Producer"], "standalone component");
    assert_eq!(left(name, "گزارش اکبر", "کبر"), ["Subject", "Producer"], "component in title, partial tail stays");
    assert_eq!(left(name, "علی\u{200C}اکبر", "گزارش سالانه"), ["Subject", "Producer"], "compound name");
    // Even when every component is too short to be a term on its own, the word edge after U+200C
    // lets `within` scrub a slice starting at that edge while rejecting a mid-component tail.
    assert_eq!(left("بی\u{200C}سر\u{200C}پا", "سر\u{200C}پا", "رپا"), ["Subject", "Producer"], "within boundary after ZWNJ");
}

/// A value whose normalized form would be far longer than itself (U+FDFA is 18 letters in NFKC)
/// isn't normalized in full: it counts as holding the removed text (fail-closed).
#[test]
fn a_value_that_normalizes_to_far_more_text_counts_as_holding_it() {
    let info = format!("<< /Subject {} /Producer (Test) >>", utf16be(&"\u{FDFA}".repeat(50)));
    let mut doc = with_metadata(b"BT /F1 10 Tf 10 100 Td (x) Tj ET", &info, "");
    assert_eq!(metadata::scrub_within(&mut doc, &["Bluefin".into()], true, 1 << 28).unwrap().removed, 1);
    assert_eq!(info_keys(&doc), ["Producer"]);
}

/// `s` as UTF-16LE bytes in hex, behind an `FF FE` byte order mark.
fn utf16le(s: &str) -> String {
    format!("<FFFE{}>", s.encode_utf16().map(|u| format!("{:02X}{:02X}", u & 0xFF, u >> 8)).collect::<String>())
}

/// ISO 32000-2 §7.9.2.2.1 defines text strings in PDFDocEncoding, UTF-16BE (`FE FF`) and UTF-8
/// (`EF BB BF`) only, but a string behind an `FF FE` mark is UTF-16LE to anyone who reads it as
/// such; read through PDFDocEncoding, Cyrillic or CJK text in it could never match. It is
/// searched as UTF-16LE in `/Info` and in the places applying leaves (here a bookmark title).
#[test]
fn a_utf16le_string_is_searched_as_utf16le() {
    let info = format!("<< /Title {} /Subject {} /Producer (Test) >>", utf16le("Синий план"), utf16le("Годовой отчёт"));
    let mut doc = with_metadata(b"BT /F1 10 Tf 10 100 Td (x) Tj ET", &info, "");
    assert_eq!(metadata::scrub_within(&mut doc, &["СИНИЙ".into()], true, 1 << 28).unwrap().removed, 1);
    assert_eq!(info_keys(&doc), ["Subject", "Producer"]);

    // A bookmark titled the same way is counted as still holding it.
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /Outlines 4 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] >>".to_vec(),
        b"<< /Type /Outlines /First 5 0 R /Last 5 0 R /Count 1 >>".to_vec(),
        format!("<< /Title {} /Parent 4 0 R /Dest [3 0 R /Fit] >>", utf16le("Синий план")).into_bytes(),
    ];
    let doc = Document::open(Arc::new(Pdf::new().objs(objs).build())).unwrap();
    assert_eq!(crate::elsewhere::find(&doc, &["СИНИЙ".into()], true), Elsewhere { bookmarks: 1, ..Default::default() });
}
