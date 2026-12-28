//! A character only the redacted text showed leaves a composite font's lists.

use super::*;

/// The font's ToUnicode map: glyphs 1 to 4 are K, E, Q and Z; glyph 0 has an entry too.
const MAP: &str = "1 begincodespacerange <0000> <FFFF> endcodespacerange 3 beginbfchar <0000> <FFFD> <0001> <004B> <0002> <0045> endbfchar 1 beginbfrange <0003> <0004> [<0051> <005A>] endbfrange";

/// The page shows glyphs 1 and 2 and, at y 150 under a mark, 3 and 4, in F1; `more` is content after
/// them. F2 is another font over F1's CIDFont, whose widths are `w`, with the encoding `encoding`.
fn composite(more: &str, w: &str, encoding: &str) -> Document {
    let font = |encoding: &str| {
        format!("<< /Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Some /Encoding /{encoding} /DescendantFonts [6 0 R] /ToUnicode 8 0 R >>")
            .into_bytes()
    };
    let content = format!("BT /F1 10 Tf 20 250 Td <00010002> Tj 0 -100 Td <0003> Tj [<0004>] TJ ET {more}");
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R /F2 10 0 R >> >> >>".to_vec(),
        stream("", content.as_bytes()),
        font("Identity-H"),
        format!("<< /Type /Font /Subtype /CIDFontType2 /BaseFont /ABCDEF+Some /FontDescriptor 7 0 R /DW 0 /W {w} /CIDToGIDMap 11 0 R >>")
            .into_bytes(),
        b"<< /Type /FontDescriptor /FontName /ABCDEF+Some /Flags 4 /CIDSet 9 0 R >>".to_vec(),
        stream("", MAP.as_bytes()),
        stream("", [0b1111_1000]),
        font(encoding),
        stream("", [0, 0, 0, 9, 0, 8, 0, 7, 0, 6]),
    ]);
    mark(&mut doc, 0, &[[10.0, 140.0, 100.0, 165.0]], "");
    doc
}

/// The CIDs with a width, those in the `/CIDSet`, and F1's ToUnicode map. The CIDs with a glyph in the
/// `/CIDToGIDMap` are those in the `/CIDSet`, .notdef aside.
fn lists(doc: &Document) -> (Vec<i64>, Vec<usize>, String) {
    let dict = |n: u32| doc.get(ObjRef::new(n, 0)).as_dict().cloned().unwrap();
    let data = |font: Dict, key: &[u8]| match &*doc.resolve(font.get(key).unwrap()) {
        Object::Stream(s) => doc.with_direct_parms(s).decoded().unwrap(),
        other => panic!("{other:?}"),
    };
    let (mut widths, mut first) = (Vec::new(), 0);
    for entry in doc.resolve(dict(6).get(b"W").unwrap()).as_array().unwrap() {
        match entry {
            Object::Array(run) => widths.extend((first..).take(run.len())),
            cid => first = cid.as_int().unwrap(),
        }
    }
    let set: Vec<usize> = data(doc.resolve(dict(6).get(b"FontDescriptor").unwrap()).as_dict().cloned().unwrap(), b"CIDSet")
        .iter()
        .enumerate()
        .flat_map(|(i, b)| (0..8).filter(move |bit| b & (0x80 >> bit) != 0).map(move |bit| i * 8 + bit))
        .collect();
    let gids = data(dict(6), b"CIDToGIDMap");
    let mapped: Vec<usize> = gids.as_chunks::<2>().0.iter().enumerate().filter(|(_, gid)| **gid != [0; 2]).map(|(cid, _)| cid).collect();
    assert_eq!(mapped, set[1..], "the CIDs with a glyph");
    (widths, set, String::from_utf8(data(dict(5), b"ToUnicode")).unwrap())
}

/// Q and Z leave the three lists, written as runs or as ranges; what the page still shows stays.
#[test]
fn characters_only_the_redacted_text_used_leave_a_composite_font() {
    for w in ["[0 [700 500 500 500 500]]", "[0 [700] 1 4 500]"] {
        let mut doc = composite("", w, "Identity-H");
        assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
        let (widths, set, map) = lists(&doc);
        assert_eq!((widths, set), (vec![0, 1, 2], vec![0, 1, 2]), "{w}");
        assert!(map.contains("<0001> <004B>") && map.contains("<0002> <0045>"), "{map}");
        assert!(!map.contains("<0051>") && !map.contains("<005A>"), "{map}");
    }
}

/// The vertical metrics, three numbers for each glyph, lose Q and Z too. A list with a number too few stays.
#[test]
fn vertical_metrics_lose_the_same_characters() {
    let run = "-900 250 800 -900 250 800";
    for (w2, cut) in [(format!("[1 [{run} {run}]]"), true), ("[1 4 -900 250 800]".into(), true), (format!("[1 [{run} {run} 5]]"), false)] {
        let mut doc = composite("", &format!("[1 4 500] /W2 {w2}"), "Identity-H");
        let list = |doc: &Document| doc.get(ObjRef::new(6, 0)).as_dict().unwrap().get(b"W2").cloned().unwrap();
        let before = list(&doc);
        assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
        if cut {
            let after = list(&doc);
            let [first, Object::Array(run)] = after.as_array().unwrap().as_slice() else { panic!("one run: {after:?}") };
            assert_eq!((first.as_int(), run.len()), (Some(1), 6), "{w2}: glyphs 1 and 2 have three numbers each");
        } else {
            assert_eq!(list(&doc), before, "{w2}");
        }
    }
}

/// Another font over the same CIDFont still shows glyph 3, the second time as a lone last byte: Q
/// stays, only Z goes.
#[test]
fn a_character_another_font_over_the_same_cid_font_shows_stays() {
    for shows in ["<0003>", "<000103>"] {
        let mut doc = composite(&format!("BT /F2 10 Tf 20 50 Td {shows} Tj ET"), "[1 4 500]", "Identity-H");
        assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
        let (widths, set, map) = lists(&doc);
        assert_eq!((widths, set), (vec![1, 2, 3], vec![0, 1, 2, 3]), "{shows}");
        assert!(map.contains("<0003> <0051>") && !map.contains("<005A>"), "{map}");
    }
}

/// The ToUnicode map of the font object `font`.
fn map_of(doc: &Document, font: u32) -> String {
    let font = doc.get(ObjRef::new(font, 0)).as_dict().cloned().unwrap();
    let Object::Stream(map) = &*doc.resolve(font.get(b"ToUnicode").unwrap()) else { panic!("no ToUnicode") };
    String::from_utf8(map.decoded().unwrap()).unwrap()
}

/// F2 has a map of its own and still shows Q: F1's map loses it. And F2 shares F1's map but shows
/// nothing: it can't keep what F1's map lost.
#[test]
fn a_map_is_judged_by_the_text_of_the_fonts_that_use_it() {
    let mut doc = composite("BT /F2 10 Tf 20 50 Td <0003> Tj ET", "[1 4 500]", "Identity-H");
    let own = doc.add((*doc.get(ObjRef::new(8, 0))).clone());
    doc.update_dict(ObjRef::new(10, 0), |f| f.set(b"ToUnicode".to_vec(), Object::Ref(own))).unwrap();
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
    let [first, second] = [5, 10].map(|font| map_of(&doc, font));
    assert!(first.contains("<004B>") && !first.contains("<0051>") && !first.contains("<005A>"), "{first}");
    assert!(second.contains("<0051>") && !second.contains("<005A>"), "{second}");

    let mut doc = composite("", "[1 4 500]", "Identity-H");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
    let unused = map_of(&doc, 10);
    assert!(unused.contains("<004B>") && !unused.contains("<0051>") && !unused.contains("<005A>"), "{unused}");
}

/// F2 is over a CIDFont of its own that shares F1's descriptor and still shows glyph 3: only F1's
/// `/CIDSet` changes.
#[test]
fn a_descriptor_another_cid_font_shares_keeps_its_set() {
    let mut doc = composite("BT /F2 10 Tf 20 50 Td <0003> Tj ET", "[1 4 500]", "Identity-H");
    let own = doc.add((*doc.get(ObjRef::new(6, 0))).clone());
    doc.update_dict(ObjRef::new(10, 0), |f| f.set(b"DescendantFonts".to_vec(), Object::Array(vec![Object::Ref(own)]))).unwrap();
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
    assert_eq!(lists(&doc).1, [0, 1, 2]);
    let own = doc.get(own).as_dict().cloned().unwrap();
    let descriptor = doc.resolve(own.get(b"FontDescriptor").unwrap()).as_dict().cloned().unwrap();
    let Object::Stream(set) = &*doc.resolve(descriptor.get(b"CIDSet").unwrap()) else { panic!("no /CIDSet") };
    assert_eq!(set.decoded().unwrap(), [0b1111_1000]);
}

/// F2 is written in place, in the page's resources or in the form's: it has no object its text is
/// listed under, so F1's lists stay.
#[test]
fn a_composite_font_written_in_place_leaves_the_lists_alone() {
    let entry = |key: &[u8], value: Object| Object::Dict([(key.to_vec(), value)].into_iter().collect());
    for in_form in [false, true] {
        let mut doc = composite(if in_form { "" } else { "BT /F2 10 Tf 20 50 Td <0003> Tj ET" }, "[1 4 500]", "Identity-H");
        let f2 = entry(b"F2", (*doc.get(ObjRef::new(10, 0))).clone());
        if in_form {
            doc.update_dict(ObjRef::new(1, 0), |c| c.set(b"AcroForm".to_vec(), entry(b"DR", entry(b"Font", f2)))).unwrap();
        } else {
            let Object::Dict(mut fonts) = f2 else { panic!("a dictionary") };
            fonts.set(b"F1".to_vec(), Object::Ref(ObjRef::new(5, 0)));
            doc.update_dict(ObjRef::new(3, 0), |p| p.set(b"Resources".to_vec(), entry(b"Font", Object::Dict(fonts)))).unwrap();
        }
        let before = lists(&doc);
        assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
        assert_eq!(lists(&doc), before, "in the form: {in_form}");
    }
}

/// A font with another encoding over the CIDFont shows CIDs that aren't read here, so its lists stay,
/// and so do widths that name a glyph nothing showed: a gap would point the removed ones out. Widths
/// that can't be read whole stay as well.
#[test]
fn lists_that_cannot_be_judged_are_left_alone() {
    let mut other = composite("BT /F2 10 Tf 20 50 Td <0003> Tj ET", "[1 4 500]", "UniJIS-UTF16-H");
    let before = lists(&other).1;
    assert_eq!(apply(&mut other, None).unwrap().glyphs, 2);
    assert_eq!(lists(&other).1, before, "another encoding");

    let mut whole = composite("", "[1 [500 500 500 500 500]]", "Identity-H");
    assert_eq!(apply(&mut whole, None).unwrap().glyphs, 2);
    assert_eq!(lists(&whole).0, [1, 2, 3, 4, 5], "a width for glyph 5");
    assert_eq!(lists(&whole).1, [0, 1, 2], "the other lists are judged on their own");

    for damaged in ["[1 [500 500 500 500] 4 3 500]", "[1 [500 (wide) 500 500]]", "[1 4 /Wide]", "[1 [500 500 500 500] 1 4 700]"] {
        let mut doc = composite("", damaged, "Identity-H");
        let widths = |doc: &Document| doc.get(ObjRef::new(6, 0)).as_dict().unwrap().get(b"W").cloned();
        let before = widths(&doc);
        assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
        assert_eq!(widths(&doc), before, "{damaged}");
    }
}

/// A damaged list is left as it is, since what comes after the damage would be lost.
#[test]
fn a_damaged_list_is_left_alone() {
    let mut doc = composite("", "[1 4 500]", "Identity-H");
    // A stored block with the list, then a block of a type that doesn't exist.
    let damaged = |data: &[u8]| {
        let len = data.len() as u16;
        let filter = [(b"Filter".to_vec(), Object::name("FlateDecode"))].into_iter().collect();
        pdfcraft_cos::Stream::from_raw(filter, [&[0x78, 1, 0][..], &len.to_le_bytes(), &(!len).to_le_bytes(), data, &[7]].concat())
    };
    for (object, data) in [(8, MAP.as_bytes()), (9, &[0b1111_1000][..]), (11, &[0, 0, 0, 9, 0, 8, 0, 7, 0, 6])] {
        doc.set(ObjRef::new(object, 0), damaged(data));
    }
    let before = lists(&doc);
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 2);
    let after = lists(&doc);
    assert_eq!((after.1, after.2), (before.1, before.2));
    assert_eq!(after.0, [1, 2], "the widths are not in a stream");
}
