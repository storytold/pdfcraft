use std::sync::Arc;

use pdfcraft_cos::{Document, Object};

use super::*;

/// One page drawing `content`, with the font `/F1`, a one-pixel image `/Im1`, the forms `forms`
/// (each a name and its content) and the property list `/Named` (with `/ActualText`) in its
/// resources. Every form has the page's XObjects in its own resources too, except one whose name
/// starts with `Bare`: it has resources of its own without `/XObject`, so it looks names up
/// where it is drawn.
fn page(content: &str, forms: &[(&str, &str)]) -> Document {
    page_with(content, &forms.iter().map(|&(name, data)| (name, data, None)).collect::<Vec<_>>())
}

/// A form for [`page_with`]: its name, its content and, if given, its own `/XObject` resources
/// (each a name and the form, or `Im1`, it names).
type Form<'a> = (&'a str, &'a str, Option<&'a [(&'a str, &'a str)]>);

/// [`page`], with forms that can have `/XObject` resources of their own instead.
fn page_with(content: &str, forms: &[Form<'_>]) -> Document {
    let stream = |dict: &str, data: &str| format!("<< {dict} /Length {} >>\nstream\n{data}\nendstream", data.len());
    let mut objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800] >>".into(),
        String::new(),
        stream("", content),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", "0"),
    ];
    let first = objs.len() + 1;
    let names: String = forms.iter().enumerate().map(|(k, (name, ..))| format!(" /{name} {} 0 R", first + k)).collect();
    let xobjects = format!("/XObject << /Im1 6 0 R{names} >>");
    let number = |target: &str| forms.iter().position(|(name, ..)| *name == target).map_or(6, |k| first + k);
    for (name, data, given) in forms {
        let own = match given {
            Some(entries) => {
                format!("/XObject <<{} >>", entries.iter().map(|(key, target)| format!(" /{key} {} 0 R", number(target))).collect::<String>())
            }
            None if name.starts_with("Bare") => String::new(),
            None => xobjects.clone(),
        };
        objs.push(stream(&format!("/Type /XObject /Subtype /Form /BBox [0 0 600 800] /Resources << /Font << /F1 5 0 R >> {own} >>"), data));
    }
    let properties = "/Properties << /Named << /ActualText (old words) >> >>";
    objs[2] = format!("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> {xobjects} {properties} >> >>");
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    Document::open(Arc::new(out)).unwrap()
}

/// The page's content, its streams joined.
fn content(doc: &Document) -> String {
    let p = pdfcraft_model::pages(doc).swap_remove(0);
    let entry = p.dict.get(b"Contents").unwrap();
    let list = match &*doc.resolve(entry) {
        Object::Array(a) => a.clone(),
        _ => vec![entry.clone()],
    };
    list.iter()
        .map(|o| match &*doc.resolve(o) {
            Object::Stream(s) => String::from_utf8_lossy(&s.decoded().unwrap()).into_owned(),
            _ => String::new(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// What a page's invisible text allows: none on a page without it, all of it on a page whose
/// layer can go whole, and some that stays on one whose layer is drawn together with the scan.
#[test]
fn a_page_s_invisible_text_is_none_removable_or_some_that_stays() {
    assert_eq!(invisible_text(&page("q 600 0 0 800 0 0 cm /Im1 Do Q BT /F1 9 Tf 10 700 Td (shown) Tj ET", &[]), 0), InvisibleText::None);
    assert_eq!(invisible_text(&page("BT /F1 9 Tf 3 Tr 10 700 Td (old) Tj ET", &[]), 0), InvisibleText::Removable);
    let wrapped = page("/Whole Do", &[("Whole", "q 600 0 0 800 0 0 cm /Im1 Do Q BT /F1 9 Tf 3 Tr 10 700 Td (old) Tj ET")]);
    assert_eq!(invisible_text(&wrapped, 0), InvisibleText::Stays);
}

/// An earlier recognition's words go; the scan and the page's visible text stay where they are.
#[test]
fn a_text_object_of_only_invisible_text_loses_its_shows_and_the_rest_stays() {
    let mut doc = page(
        "q 600 0 0 800 0 0 cm /Im1 Do Q BT /F1 9 Tf 3 Tr 10 700 Td (old) Tj 40 0 Td [(words)] TJ ET BT /F1 9 Tf 0 Tr 10 50 Td (kept) Tj ET",
        &[],
    );
    let removed = remove_invisible_text(&mut doc, 0).unwrap();
    assert!(removed.shows > 0 && removed.forms == 0, "{removed:?}");
    let after = content(&doc);
    assert!(!after.contains("(old)") && !after.contains("(words)"), "the invisible words are gone: {after}");
    assert!(after.contains("(kept)") && after.contains("/Im1 Do"), "the visible text and the scan stay: {after}");
}

/// A text object that shows visible text too can't lose its invisible shows (that would move the
/// visible text drawn after them), and neither can a form that draws the scan and the layer
/// together, at any depth. Such a page is refused whole and left as it is: a new layer over the
/// part that stays would hold its words twice.
#[test]
fn invisible_text_drawn_together_with_what_shows_is_refused_whole() {
    let mixed = "BT /F1 9 Tf 3 Tr 10 700 Td (hidden) Tj 0 Tr (shown) Tj ET";
    let mut doc = page(mixed, &[]);
    assert!(!can_remove_invisible_text(&doc, 0));
    assert!(remove_invisible_text(&mut doc, 0).is_err());
    assert!(content(&doc).contains("(hidden)"), "nothing changed");

    let mut wrapped =
        page("q /Whole Do Q", &[("Whole", "q 600 0 0 800 0 0 cm /Im1 Do Q /Layer Do"), ("Layer", "BT /F1 9 Tf 3 Tr 10 700 Td (old) Tj ET")]);
    assert!(!can_remove_invisible_text(&wrapped, 0), "the layer sits inside a form that draws the scan too");
    assert!(remove_invisible_text(&mut wrapped, 0).is_err());
    assert!(content(&wrapped).contains("/Whole Do"));
}

/// A text object opened inside another (which the format doesn't allow) leaves the shows before
/// it pending: they would stay on the page, so the page is refused.
#[test]
fn a_text_object_opened_inside_another_keeps_the_page_as_it_is() {
    let mut doc = page("BT /F1 9 Tf 3 Tr 10 700 Td (first) Tj BT (second) Tj ET ET", &[]);
    assert!(!can_remove_invisible_text(&doc, 0));
    assert!(remove_invisible_text(&mut doc, 0).is_err());
    assert!(content(&doc).contains("(first)") && content(&doc).contains("(second)"), "nothing changed");
}

/// Invisible text inside marked content with `/ActualText` stays, given inline or named in the
/// page's `/Properties`, and so does a form of it: the replacement text would go on reading from
/// the scan the span marks too. Marked content without one (a tagged page's paragraph) doesn't
/// keep it.
#[test]
fn invisible_text_a_replacement_text_marks_stays() {
    let scan = "q 600 0 0 800 0 0 cm /Im1 Do Q";
    let layer = "BT /F1 9 Tf 3 Tr 10 700 Td (old) Tj ET";
    for (content_of_page, forms) in [
        (format!("/Span <</ActualText (old words)>> BDC {scan} {layer} EMC"), vec![]),
        (format!("/Span /Named BDC {scan} {layer} EMC"), vec![]),
        (format!("/Span <</ActualText (old words)>> BDC {scan} /Layer Do EMC"), vec![("Layer", layer)]),
    ] {
        let mut doc = page(&content_of_page, &forms);
        assert!(!can_remove_invisible_text(&doc, 0), "{content_of_page}");
        assert!(remove_invisible_text(&mut doc, 0).is_err(), "{content_of_page}");
        assert_eq!(content(&doc), content_of_page, "nothing changed");
    }
    let mut tagged = page(&format!("/P <</MCID 0>> BDC {layer} EMC"), &[]);
    assert!(can_remove_invisible_text(&tagged, 0));
    remove_invisible_text(&mut tagged, 0).unwrap();
    assert!(!content(&tagged).contains("(old)"), "{}", content(&tagged));
}

/// A form with resources of its own but no `/XObject` among them looks names up where it is drawn,
/// as renderers do: the invisible text of a form it draws from the page's resources counts, and
/// the page is refused rather than keeping that text beside a new layer.
#[test]
fn a_form_named_in_the_resources_of_what_draws_it_counts() {
    let forms = [("BareOuter", "q /Layer Do Q"), ("Layer", "BT /F1 9 Tf 3 Tr 10 600 Td (rest) Tj ET")];
    let mut doc = page("BT /F1 9 Tf 3 Tr 10 700 Td (first) Tj ET /BareOuter Do", &forms);
    assert_eq!(invisible_text(&doc, 0), InvisibleText::Stays);
    assert!(remove_invisible_text(&mut doc, 0).is_err());
    assert!(content(&doc).contains("(first)"), "nothing changed");
}

/// What a form without `/XObject` resources of its own draws depends on where it is drawn. Drawn
/// by one form whose `/Leaf` is an image and by another whose `/Leaf` is a form of invisible
/// text, the second drawing's invisible text counts, whichever comes first.
#[test]
fn a_form_that_looks_names_up_where_it_is_drawn_counts_for_each_drawing() {
    let by_image: &[(&str, &str)] = &[("BareShared", "BareShared"), ("Leaf", "Im1")];
    let by_layer: &[(&str, &str)] = &[("BareShared", "BareShared"), ("Leaf", "Layer")];
    let forms = [
        ("ByImage", "/BareShared Do", Some(by_image)),
        ("ByLayer", "/BareShared Do", Some(by_layer)),
        ("BareShared", "/Leaf Do", None),
        ("Layer", "BT /F1 9 Tf 3 Tr 10 600 Td (rest) Tj ET", None),
    ];
    for order in ["/ByImage Do /ByLayer Do", "/ByLayer Do /ByImage Do"] {
        let doc = page_with(&format!("BT /F1 9 Tf 3 Tr 10 700 Td (first) Tj ET {order}"), &forms);
        assert_eq!(invisible_text(&doc, 0), InvisibleText::Stays, "{order}");
    }
}

/// A form drawn many times from the same place is read once, though its names reach the page's
/// resources: each reading counts against the limit on forms read for a page, past which the page
/// would be refused.
#[test]
fn a_form_drawn_again_and_again_from_one_place_is_read_once() {
    let stamps = "/BareStamp Do ".repeat(600);
    let doc = page(&format!("BT /F1 9 Tf 3 Tr 10 700 Td (first) Tj ET {stamps}"), &[("BareStamp", "q /Im1 Do Q")]);
    assert_eq!(invisible_text(&doc, 0), InvisibleText::Removable);
}

/// A form of invisible text that marks it with `/ActualText` of its own, inline or named, keeps
/// it: that text is the page's logical text, so the form isn't dropped and the page is refused, as
/// for invisible text in such a span on the page.
#[test]
fn a_form_s_own_replacement_text_keeps_its_invisible_text() {
    for marked in ["/Span <</ActualText (old words)>> BDC", "/Span /Named BDC"] {
        let form = format!("{marked} BT /F1 9 Tf 3 Tr 10 600 Td (rest) Tj ET EMC");
        let mut doc = page("BT /F1 9 Tf 3 Tr 10 700 Td (first) Tj ET /Layer Do", &[("Layer", &form)]);
        assert_eq!(invisible_text(&doc, 0), InvisibleText::Stays, "{marked}");
        assert!(remove_invisible_text(&mut doc, 0).is_err(), "{marked}");
    }
}

/// Invisible text in a content stream damaged partway can't be taken off: the stream would be
/// written from what decoded, losing what follows the damage. The page doesn't count as one
/// whose earlier recognition can go, and is left as stored.
#[test]
fn invisible_text_in_a_stream_damaged_partway_stays() {
    let mut doc = page("", &[]);
    let damaged = crate::tests::damaged_flate(b"BT /F1 9 Tf 3 Tr 10 700 Td (old) Tj ET\n", b"BT /F1 9 Tf 10 600 Td (after) Tj ET");
    doc.set(pdfcraft_cos::ObjRef::new(4, 0), damaged.clone());
    assert!(!can_remove_invisible_text(&doc, 0));
    assert!(remove_invisible_text(&mut doc, 0).is_err());
    let contents = pdfcraft_model::pages(&doc)[0].dict.get(b"Contents").cloned();
    assert_eq!(contents, Some(Object::Ref(pdfcraft_cos::ObjRef::new(4, 0))));
    let Object::Stream(kept) = &*doc.get(pdfcraft_cos::ObjRef::new(4, 0)) else { panic!("not a stream") };
    assert_eq!(kept.raw, damaged.raw, "stored as it was");
}

/// A form damaged partway after invisible shows still draws what follows the damage, so the page
/// keeps its `Do` for it.
#[test]
fn a_form_damaged_partway_is_still_drawn() {
    let mut doc = page("/Layer Do", &[("Layer", "")]);
    assert_eq!(invisible_text(&doc, 0), InvisibleText::None);
    let mut damaged = crate::tests::damaged_flate(b"BT /F1 9 Tf 3 Tr 10 700 Td (old) Tj ET\n", b"BT /F1 9 Tf 0 Tr 10 600 Td (after) Tj ET");
    for (key, value) in [("Type", "XObject"), ("Subtype", "Form")] {
        damaged.dict.set(key.as_bytes().to_vec(), Object::name(value));
    }
    doc.set(pdfcraft_cos::ObjRef::new(7, 0), damaged);
    assert_eq!(invisible_text(&doc, 0), InvisibleText::Stays);
    assert!(remove_invisible_text(&mut doc, 0).is_err());
    assert!(content(&doc).contains("/Layer Do"));
}

/// Invisible text in a stream read whole stays too when another of the page's streams isn't: what
/// that one holds isn't known, and invisible text in it would stay beside the new words.
#[test]
fn invisible_text_beside_a_stream_not_read_whole_stays() {
    let mut doc = page("BT /F1 9 Tf 3 Tr 10 700 Td (first) Tj ET", &[("Spare", "")]);
    assert_eq!(invisible_text(&doc, 0), InvisibleText::Removable);
    // The spare form's object becomes the page's second content stream, damaged partway.
    let (first, second) = (pdfcraft_cos::ObjRef::new(4, 0), pdfcraft_cos::ObjRef::new(7, 0));
    doc.set(second, crate::tests::damaged_flate(b"BT /F1 9 Tf 0 Tr 10 600 Td (shown) Tj ET\n", b"BT /F1 9 Tf 3 Tr 10 500 Td (lost) Tj ET"));
    let page = pdfcraft_model::pages(&doc)[0].obj;
    doc.update_dict(page, |d| d.set(b"Contents".to_vec(), Object::Array(vec![Object::Ref(first), Object::Ref(second)]))).unwrap();
    assert_eq!(invisible_text(&doc, 0), InvisibleText::Stays);
    assert!(remove_invisible_text(&mut doc, 0).is_err());
}

/// A form that holds only invisible text is no longer drawn, whether it sets the mode itself or
/// inherits it from where it is drawn. A form that paints something too, or whose text shows
/// (the mode was restored before it is drawn), is drawn as before.
#[test]
fn only_a_form_of_invisible_text_is_no_longer_drawn() {
    let mut doc = page(
        "q /Layer Do Q q /Art Do Q q 3 Tr /Inherits Do Q q 3 Tr Q /Shows Do /Im1 Do",
        &[
            ("Layer", "BT /F1 9 Tf 3 Tr 10 700 Td (old) Tj ET"),
            ("Art", "BT /F1 9 Tf 10 400 Td (label) Tj ET 0 0 10 10 re f"),
            ("Inherits", "BT /F1 9 Tf 10 600 Td (older) Tj ET"),
            ("Shows", "BT /F1 9 Tf 10 500 Td (visible) Tj ET"),
        ],
    );
    let removed = remove_invisible_text(&mut doc, 0).unwrap();
    assert_eq!(removed.forms, 2, "{removed:?}");
    let after = content(&doc);
    assert!(!after.contains("/Layer Do") && !after.contains("/Inherits Do"), "the layers are no longer drawn: {after}");
    assert!(after.contains("/Art Do") && after.contains("/Shows Do") && after.contains("/Im1 Do"), "the rest is drawn: {after}");
}

/// `'` and `"` move to the next line as well as showing text (and `"` sets the spacing first):
/// what goes is the text, so the text object still moves the same way. Written without a space
/// before the shows (a string is a delimiter; `'` and `"` are regular characters, so a space must
/// follow them), the operators that stay still read as operators of their own.
#[test]
fn a_quote_show_keeps_its_line_move_and_spacing() {
    let mut doc = page("BT /F1 9 Tf 12 TL 3 Tr 10 700 Td(a)' 1 2(b)\" ET", &[]);
    let removed = remove_invisible_text(&mut doc, 0).unwrap();
    assert!(removed.shows > 0, "{removed:?}");
    let after = content(&doc);
    assert!(!after.contains("(a)") && !after.contains("(b)"), "{after}");
    let ops: Vec<Vec<u8>> = pdfcraft_content::parse(after.as_bytes()).ops.into_iter().map(|op| op.op).collect();
    let count = |name: &[u8]| ops.iter().filter(|op| op.as_slice() == name).count();
    assert_eq!(count(b"T*"), 2, "both line moves stay: {after}");
    assert_eq!((count(b"Td"), count(b"Tw"), count(b"Tc"), count(b"ET")), (1, 1, 1, 1), "nothing ran together: {after}");
}

/// A page with nothing invisible is left as it is.
#[test]
fn a_page_without_invisible_text_is_left_alone() {
    let before = "BT /F1 9 Tf 10 50 Td (kept) Tj ET";
    let mut doc = page(before, &[]);
    let removed = remove_invisible_text(&mut doc, 0).unwrap();
    assert!(!removed.any());
    assert_eq!(content(&doc).trim(), before);
}

/// This app's recognized-text layer is marked `/OCR`; another program's layer is not, and only
/// that one is "earlier recognition by another program".
#[test]
fn this_apps_recognized_text_layer_is_told_from_another_programs() {
    let own = page("q /Im1 Do Q /OCR BMC q BT 3 Tr /F1 9 Tf 10 700 Td (ours) Tj ET Q EMC", &[]);
    assert!(has_recognized_text_layer(&own, 0));
    let foreign = page("q /Im1 Do Q BT 3 Tr /F1 9 Tf 10 700 Td (theirs) Tj ET", &[]);
    assert!(!has_recognized_text_layer(&foreign, 0));
}

/// A page whose only content stream can't be read, or is damaged before any show, has no shows
/// found; that is not known to be none, so it isn't "none" and isn't taken off.
#[test]
fn content_not_read_whole_with_no_shows_found_is_not_none() {
    let at = pdfcraft_cos::ObjRef::new(4, 0);
    let mut damaged = page("", &[]);
    damaged.set(at, crate::tests::damaged_flate(b"q Q\n", b"BT /F1 9 Tf 3 Tr 10 700 Td (lost) Tj ET"));
    assert_eq!(invisible_text(&damaged, 0), InvisibleText::Stays);
    assert!(remove_invisible_text(&mut damaged, 0).is_err(), "nothing is taken off a page not read whole");
    let mut unread = page("", &[]);
    let mut dict = pdfcraft_cos::Dict::new();
    dict.set(b"Filter".to_vec(), Object::name("NoSuchDecode"));
    unread.set(at, pdfcraft_cos::Stream::from_raw(dict, b"BT 3 Tr (x) Tj ET".to_vec()));
    assert_eq!(invisible_text(&unread, 0), InvisibleText::Stays);
    assert_eq!(invisible_text(&page("q Q", &[]), 0), InvisibleText::None, "a page read whole with none stays none");
}

/// Several pages go in one call, a page named twice once; one past the end is an error.
#[test]
fn several_pages_are_cleared_in_one_call() {
    let mut doc = page("BT /F1 9 Tf 3 Tr 10 700 Td (old) Tj ET", &[]);
    assert!(matches!(remove_invisible_text_from(&mut doc.clone(), &[0, 1]), Err(EditError::NoSuchPage(1))));
    assert_eq!(remove_invisible_text_from(&mut doc, &[0, 0]).unwrap().shows, 1);
    assert_eq!(invisible_text(&doc, 0), InvisibleText::None);
}
