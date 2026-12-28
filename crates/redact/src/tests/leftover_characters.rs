//! A character only the redacted text showed leaves its font's `/ToUnicode` map and `/Widths`.

use super::*;

/// F1's ToUnicode map.
const MAP: &str = "1 begincodespacerange <00> <FF> endcodespacerange 8 beginbfchar <20> <0020> <45> <0045> <4B> <004B> <50> <0050> <51> <0051> <5A> <005A> <61> <0061> <62> <0062> endbfchar";

/// F1's `/Widths`: 500 for the characters of `shown`, 0 for the others, as in a subset.
fn shown_widths(shown: &str) -> Object {
    Object::Array((' '..='~').map(|c| Object::Int(if shown.contains(c) { 500 } else { 0 })).collect())
}

/// Page 1 shows "KEEP ab" and, at y 150, "QZ" in F1, a subset with a ToUnicode map; the mark over
/// "QZ" removes them. Page 2 draws `page2` with the resources `res2`, objects 10 on being `extra`.
/// The catalog also holds `form`.
fn two_pages(form: &str, page2: &[u8], res2: &str, extra: Vec<Vec<u8>>) -> Document {
    let page = |c: u32, res: &str| format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents {c} 0 R /Resources << {res} >> >>");
    let mut widths = Vec::new();
    pdfcraft_cos::serialize(&shown_widths("KEEP abQZ"), &mut widths);
    let mut objs = vec![
        format!("<< /Type /Catalog /Pages 2 0 R {form} >>").into_bytes(),
        b"<< /Type /Pages /Kids [3 0 R 8 0 R] /Count 2 >>".to_vec(),
        page(4, "/Font << /F1 5 0 R >>").into_bytes(),
        stream("", b"BT /F1 10 Tf 20 250 Td (KEEP ab) Tj 0 -100 Td (QZ) Tj ET"),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /ABCDEF+Helvetica /Encoding /WinAnsiEncoding /FirstChar 32 /LastChar 126 /Widths 6 0 R /ToUnicode 7 0 R >>".to_vec(),
        widths,
        stream("", MAP.as_bytes()),
        page(9, res2).into_bytes(),
        stream("", page2),
    ];
    objs.extend(extra);
    let mut doc = pdf(objs);
    mark(&mut doc, 0, &[[10.0, 140.0, 100.0, 165.0]], "");
    doc
}

/// Page 2 shows "Z" in F1.
fn shows_z(form: &str) -> Document {
    two_pages(form, b"BT /F1 10 Tf 20 250 Td (Z) Tj ET", "/Font << /F1 5 0 R >>", Vec::new())
}

/// F1's widths and its ToUnicode map.
fn lists(doc: &Document) -> (Vec<f64>, String) {
    let font = doc.get(ObjRef::new(5, 0)).as_dict().cloned().unwrap();
    let widths: Vec<f64> = doc.resolve(font.get(b"Widths").unwrap()).as_array().unwrap().iter().filter_map(Object::as_f64).collect();
    let Object::Stream(map) = &*doc.resolve(font.get(b"ToUnicode").unwrap()) else { panic!("no ToUnicode") };
    (widths, String::from_utf8_lossy(&doc.with_direct_parms(map).decoded().unwrap()).into_owned())
}

/// The widths of Q, Z and K.
fn qzk(widths: &[f64]) -> [f64; 3] {
    (*b"QZK").map(|c| widths[usize::from(c) - 32])
}

/// Q is shown nowhere after the apply: it leaves F1's map and its width is 0. Z stays, page 2
/// still shows it, and so does K, which page 1 still shows. Also when the map's `/DecodeParms` is
/// given by reference.
#[test]
fn characters_only_the_redacted_text_used_leave_the_fonts() {
    for indirect in [false, true] {
        let mut doc = shows_z("");
        if indirect {
            let map = predicted(&mut doc, pdfcraft_cos::Dict::new(), MAP.as_bytes());
            doc.set(ObjRef::new(7, 0), map);
        }
        assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
        let (widths, map) = lists(&doc);
        assert_eq!(qzk(&widths), [0.0, 500.0, 500.0], "widths of Q, Z and K, parameters by reference: {indirect}");
        assert!(!map.contains("<51>") && map.contains("<5A> <005A>") && map.contains("<4B> <004B>"), "{map}");
    }
}

/// Page 2 shows "Z" in F1 through an object that only names F1's: Z stays.
#[test]
fn a_font_named_through_another_object_is_the_same_font() {
    let mut doc = two_pages("", b"BT /F2 10 Tf 20 250 Td (Z) Tj ET", "/Font << /F2 10 0 R >>", vec![b"5 0 R".to_vec()]);
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
    let (widths, map) = lists(&doc);
    assert_eq!(qzk(&widths), [0.0, 500.0, 500.0]);
    assert!(map.contains("<5A> <005A>") && !map.contains("<0051>"), "{map}");
}

/// Page 2 lists another font with F1's map. It shows no text, and the map loses Q for both; or it
/// shows Q, which then stays.
#[test]
fn a_map_two_fonts_share_is_judged_by_the_text_of_both() {
    let other = b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier /ToUnicode 7 0 R >>";
    for (text, stays) in [("(Z)", false), ("/F2 10 Tf (Q)", true)] {
        let page2 = format!("BT /F1 10 Tf 20 250 Td {text} Tj ET");
        let mut doc = two_pages("", page2.as_bytes(), "/Font << /F1 5 0 R /F2 10 0 R >>", vec![other.to_vec()]);
        assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
        let map = |font: u32| {
            let font = doc.get(ObjRef::new(font, 0)).as_dict().cloned().unwrap();
            let Object::Stream(map) = &*doc.resolve(font.get(b"ToUnicode").unwrap()) else { panic!("no ToUnicode") };
            String::from_utf8_lossy(&map.decoded().unwrap()).into_owned()
        };
        for font in [5, 10] {
            assert_eq!(map(font).contains("<51>"), stays, "the map of object {font}, {text}");
        }
        assert_eq!(qzk(&lists(&doc).0)[0], 0.0, "Q's width in F1");
    }
}

/// A font the form fields write with may show any character later, and so may any font when the
/// form's `/DR` can't be read: it is left as it was.
#[test]
fn a_font_the_form_fields_use_is_left_alone() {
    let placed = format!("/AcroForm << /DR << /Font << /Helv {PLACED} >> >> >>");
    for form in ["/AcroForm << /DR << /Font << /Helv 5 0 R >> >> >>", "/AcroForm << /DR [5 0 R] >>", &placed] {
        let mut doc = shows_z(form);
        let before = lists(&doc);
        assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
        assert_eq!(lists(&doc), before, "{form}");
    }
}

/// A list with characters the document never showed (X here) is a whole font's: only a gap in it
/// would say what was removed, so it is left as it was. Each list is judged on its own.
#[test]
fn a_list_of_more_than_the_shown_characters_is_left_alone() {
    let whole_map = MAP.replace("8 beginbfchar", "9 beginbfchar <58> <0058>");
    for (widths, map) in [("KEEP abQZX", MAP), ("KEEP abQZ", whole_map.as_str())] {
        let mut doc = shows_z("");
        doc.set(ObjRef::new(6, 0), shown_widths(widths));
        doc.set(ObjRef::new(7, 0), pdfcraft_cos::Stream::flate(Default::default(), map.as_bytes()));
        assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
        let (after, text) = lists(&doc);
        assert_eq!(qzk(&after)[0] == 0.0, !widths.contains('X'), "Q's width, listed: {widths}");
        assert_eq!(text.contains("<51>"), map.contains("<58>"), "{text}");
    }
}

/// A map that can't be written again in full is left as it is: one that builds on another through its
/// dictionary's `/UseCMap`, and one that is damaged after a part that can be read. Only the widths go.
#[test]
fn a_map_that_cannot_be_written_again_is_left_as_it_is() {
    let entry = |key: &str, name: &str| -> pdfcraft_cos::Dict { [(key.as_bytes().to_vec(), Object::name(name))].into_iter().collect() };
    // A stored block with the map, then a block of a type that doesn't exist.
    let len = MAP.len() as u16;
    let damaged = [&[0x78, 1, 0][..], &len.to_le_bytes(), &(!len).to_le_bytes(), MAP.as_bytes(), &[7]].concat();
    for (case, map) in [
        ("built on another", pdfcraft_cos::Stream::flate(entry("UseCMap", "Base"), MAP.as_bytes())),
        ("damaged", pdfcraft_cos::Stream::from_raw(entry("Filter", "FlateDecode"), damaged)),
    ] {
        let mut doc = shows_z("");
        doc.set(ObjRef::new(7, 0), Object::Stream(map));
        let before = doc.get(ObjRef::new(7, 0));
        assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
        assert_eq!(qzk(&lists(&doc).0)[0], 0.0, "Q's width, {case}");
        assert_eq!(doc.get(ObjRef::new(7, 0)), before, "the map, {case}");
    }
}

/// Page 2 still shows Q, through a form whose `/Subtype` is given by reference: Q stays.
#[test]
fn text_in_a_form_named_by_reference_keeps_its_characters() {
    let form = stream("/Subtype 11 0 R /BBox [0 0 300 300] /Resources << /Font << /F1 5 0 R >> >>", b"BT /F1 10 Tf 20 250 Td (Q) Tj ET");
    let mut doc = two_pages("", b"/Fm Do", "/XObject << /Fm 10 0 R >>", vec![form, b"/Form".to_vec()]);
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
    let (widths, map) = lists(&doc);
    assert_eq!(qzk(&widths)[0], 500.0, "Q's width");
    assert!(map.contains("<51> <0051>"), "{map}");
}

/// Page 2 shows a Type 3 font whose `/Subtype` is given by reference. Its glyph shows Q in F1,
/// which the scan doesn't read, so every font is left as it was.
#[test]
fn a_type3_font_named_by_reference_leaves_the_fonts_alone() {
    let type3 = b"<< /Type /Font /Subtype 11 0 R /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 65 /Widths [500] /Encoding << /Differences [65 /A] >> /CharProcs << /A 12 0 R >> /Resources << /Font << /F1 5 0 R >> >> >>";
    let glyph = stream("", b"500 0 d0 BT /F1 10 Tf (Q) Tj ET");
    let page2 = b"BT /F3 10 Tf 20 250 Td (A) Tj ET";
    let mut doc = two_pages("", page2, "/Font << /F1 5 0 R /F3 10 0 R >>", vec![type3.to_vec(), b"/Type3".to_vec(), glyph]);
    let before = lists(&doc);
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
    assert_eq!(lists(&doc), before);
}

/// A font with F1's map, written in place.
const PLACED: &str = "<< /Type /Font /Subtype /Type1 /BaseFont /Courier /ToUnicode 7 0 R >>";

/// Page 2 shows Q in such a font. That text is listed under no font object, so nothing changes.
#[test]
fn a_font_written_in_place_that_shares_a_map_leaves_the_fonts_alone() {
    let mut doc = two_pages("", b"BT /F2 10 Tf 20 250 Td (Q) Tj ET", &format!("/Font << /F2 {PLACED} >>"), Vec::new());
    let before = lists(&doc);
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
    assert_eq!(lists(&doc), before);
}

/// A Type 3 font written in place, in the resources of a comment's appearance.
#[test]
fn a_type3_font_written_in_place_leaves_the_fonts_alone() {
    let type3 = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 65 /Widths [500] /Encoding << /Differences [65 /A] >> /CharProcs << /A 11 0 R >> /Resources << /Font << /F1 5 0 R >> >> >>";
    let look = stream(&format!("/Subtype /Form /BBox [0 0 50 50] /Resources << /Font << /F3 {type3} >> >>"), b"BT /F3 10 Tf (A) Tj ET");
    let glyph = stream("", b"500 0 d0 BT /F1 10 Tf (Q) Tj ET");
    let stamp = b"<< /Type /Annot /Subtype /Stamp /Rect [10 10 60 60] /AP << /N 10 0 R >> >>";
    let mut doc = two_pages("", b"", "", vec![look, glyph, stamp.to_vec()]);
    doc.update_dict(ObjRef::new(8, 0), |page| page.set(b"Annots".to_vec(), Object::Array(vec![Object::Ref(ObjRef::new(12, 0))]))).unwrap();
    let before = lists(&doc);
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
    assert_eq!(lists(&doc), before);
}

/// Page 2 shows "Z" in F1 after a graphics state whose `/Font` is not `[font size]`. It sets no font, so
/// Z is F1's and stays.
#[test]
fn a_graphics_state_with_a_malformed_font_sets_none() {
    for entry in ["[10 0 R]", "[10 0 R 10 0]", "[10 0 R /Ten]"] {
        let res = format!("/Font << /F1 5 0 R >> /ExtGState << /G1 << /Font {entry} >> >>");
        let other = b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>".to_vec();
        let mut doc = two_pages("", b"BT /F1 10 Tf /G1 gs 20 250 Td (Z) Tj ET", &res, vec![other]);
        assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
        assert_eq!(qzk(&lists(&doc).0), [0.0, 500.0, 500.0], "the widths of Q, Z and K, {entry}");
    }
}

/// A hidden page template (`/Names /Templates`) is out of the page tree, but a form can show it
/// later. It shows Q, so Q keeps its width and its map entry; so it does when the name dictionary
/// can't be read.
#[test]
fn a_hidden_page_template_keeps_its_characters() {
    let template = b"<< /Type /Template /MediaBox [0 0 300 300] /Contents 11 0 R /Resources << /Font << /F1 5 0 R >> >> >>";
    let body = stream("", b"BT /F1 10 Tf 20 250 Td (Q) Tj ET");
    for names in ["/Names << /Templates << /Names [(extra) 10 0 R] >> >>", "/Names 99 0 R"] {
        let mut doc = two_pages(names, b"", "", vec![template.to_vec(), body.clone()]);
        assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
        let (widths, map) = lists(&doc);
        assert_eq!(qzk(&widths)[0], 500.0, "Q's width, {names}");
        assert!(map.contains("<51> <0051>"), "{map}");
    }
}

/// An encoding and a descriptor that name the characters "EKPQZab", and `more`.
fn named(more: &str) -> [Vec<u8>; 2] {
    let code = more.bytes().next().map(|c| format!("{c} /{more}")).unwrap_or_default();
    let set = if more.is_empty() { String::new() } else { format!("/{more}") };
    [
        format!("<< /Type /Encoding /Differences [32 /space 69 /E 75 /K 80 /P /Q {code} 90 /Z 97 /a /b] >>").into_bytes(),
        format!("<< /Type /FontDescriptor /FontName /ABCDEF+Helvetica /Flags 32 /CharSet (/space/E/K/P/Q{set}/Z/a/b) >>").into_bytes(),
    ]
}

/// F1 with object 10 as its encoding, written in the font when `inside`, and object 11 as its descriptor.
fn name_glyphs(doc: &mut Document, inside: bool) {
    let encoding = if inside { (*doc.get(ObjRef::new(10, 0))).clone() } else { Object::Ref(ObjRef::new(10, 0)) };
    doc.update_dict(ObjRef::new(5, 0), |font| {
        font.set(b"Encoding".to_vec(), encoding);
        font.set(b"FontDescriptor".to_vec(), Object::Ref(ObjRef::new(11, 0)));
    })
    .unwrap();
}

/// F1's `/Differences` with a code for every name, and its `/CharSet`.
fn glyph_names(doc: &Document) -> (Vec<(i64, String)>, String) {
    let font = doc.get(ObjRef::new(5, 0)).as_dict().cloned().unwrap();
    let under = |key: &[u8]| doc.resolve(font.get(key).unwrap()).as_dict().cloned().unwrap();
    let (mut names, mut code) = (Vec::new(), 0);
    for item in under(b"Encoding").get(b"Differences").unwrap().as_array().unwrap() {
        if let Object::Name(name) = item {
            names.push((code, String::from_utf8_lossy(name).into_owned()));
            code += 1;
        } else {
            code = item.as_int().unwrap();
        }
    }
    let set = under(b"FontDescriptor").get(b"CharSet").unwrap().as_string().unwrap().bytes.clone();
    (names, String::from_utf8(set).unwrap())
}

/// The name of Q leaves the encoding, written in the font or not, and the `/CharSet`. The other names keep
/// their codes.
#[test]
fn the_names_of_characters_only_the_redacted_text_used_leave_the_font() {
    for inside in [false, true] {
        let mut doc = two_pages("", b"BT /F1 10 Tf 20 250 Td (Z) Tj ET", "/Font << /F1 5 0 R >>", named("").to_vec());
        name_glyphs(&mut doc, inside);
        let (mut names, set) = glyph_names(&doc);
        assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
        names.retain(|(_, name)| name != "Q");
        assert_eq!(glyph_names(&doc), (names, set.replace("/Q", "")), "in the font: {inside}");
    }
}

/// Names stay when another font over the same encoding and descriptor still shows Q and Z, also one written
/// in place, when the form's fields write with it, in a list of more names than the text used, and in a
/// `/CharSet` when only the font program names Q.
#[test]
fn names_that_cannot_be_judged_stay() {
    let other = "/Type /Font /Subtype /Type1 /BaseFont /ABCDEF+Helvetica /Encoding 10 0 R /FontDescriptor 11 0 R";
    let shows_both = b"BT /F2 10 Tf 20 250 Td (QZ) Tj ET";
    let field = "/AcroForm << /DR << /Font << /Helv 12 0 R >> >> >>";
    for (form, page2, placed) in [("", &shows_both[..], false), ("", shows_both, true), (field, b"", false)] {
        let res2 = if placed { format!("/Font << /F2 << {other} >> >>") } else { "/Font << /F2 12 0 R >>".into() };
        let mut doc = two_pages(form, page2, &res2, [&named("")[..], &[format!("<< {other} >>").into_bytes()]].concat());
        name_glyphs(&mut doc, false);
        let before = glyph_names(&doc);
        assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
        assert_eq!(glyph_names(&doc), before, "{form} placed: {placed}");
    }

    let mut doc = two_pages("", b"", "", vec![named("X")[0].clone(), named("")[1].clone()]);
    name_glyphs(&mut doc, false);
    let before = glyph_names(&doc);
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
    let after = glyph_names(&doc);
    assert_eq!(after.0, before.0, "an encoding that names X");
    assert!(!after.1.contains("/Q"), "the set is judged on its own: {}", after.1);

    let no_q = b"<< /Type /Encoding /Differences [32 /space 69 /E 75 /K 80 /P 90 /Z 97 /a /b] >>".to_vec();
    let mut doc = two_pages("", b"", "", vec![no_q, named("")[1].clone()]);
    name_glyphs(&mut doc, false);
    let set = glyph_names(&doc).1;
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
    assert_eq!(glyph_names(&doc).1, set, "a name only the program gives");
}
