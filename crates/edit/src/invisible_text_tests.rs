use std::sync::Arc;

use pdfcraft_cos::{Document, Object};

use super::*;

/// One page drawing `content`, with the font `/F1`, a one-pixel image `/Im1` and the forms
/// `forms` (each a name and its content) in its resources.
fn page(content: &str, forms: &[(&str, &str)]) -> Document {
    let stream = |dict: &str, data: &str| format!("<< {dict} /Length {} >>\nstream\n{data}\nendstream", data.len());
    let mut objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800] >>".into(),
        String::new(),
        stream("", content),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", "0"),
    ];
    // Every form gets the page's XObjects too, so a form can draw the image and the other forms.
    let first = objs.len() + 1;
    let names: String = forms.iter().enumerate().map(|(k, (name, _))| format!(" /{name} {} 0 R", first + k)).collect();
    let xobjects = format!("/XObject << /Im1 6 0 R{names} >>");
    for (_, data) in forms {
        objs.push(stream(&format!("/Type /XObject /Subtype /Form /BBox [0 0 600 800] /Resources << /Font << /F1 5 0 R >> {xobjects} >>"), data));
    }
    objs[2] = format!("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> {xobjects} >> >>");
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
