//! Printer marks and the page boxes: the marks must show inside the crop box, and running
//! again must not move the trim box or grow the page.

use pdfcraft_cos::{Dict, Document, Object};
use pdfcraft_edit::{PrinterMarks, add_printer_marks};

fn rect(r: [f64; 4]) -> Object {
    Object::Array(r.iter().map(|v| Object::Real(*v)).collect())
}

/// One empty page with these boxes set on it.
fn page_with(boxes: &[(&[u8], [f64; 4])]) -> Document {
    let mut doc = Document::new_empty();
    let pages = doc.get(doc.root().unwrap()).as_dict().unwrap().reference(b"Pages").unwrap();
    let mut page = Dict::new();
    page.set(b"Type".to_vec(), Object::name("Page"));
    page.set(b"Parent".to_vec(), Object::Ref(pages));
    for (key, r) in boxes {
        page.set(key.to_vec(), rect(*r));
    }
    let page = doc.add(page);
    doc.update_dict(pages, |d| {
        d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(page)]));
        d.set(b"Count".to_vec(), Object::Int(1));
    })
    .unwrap();
    doc
}

fn page_box(doc: &Document, key: &[u8]) -> Option<Vec<f64>> {
    let page = pdfcraft_model::pages(doc).first().cloned()?;
    let a = page.dict.get(key).map(|o| doc.resolve(o))?;
    Some(a.as_array()?.iter().filter_map(|v| doc.resolve(v).as_f64()).collect())
}

/// A crop box cut to the trim inside a large media box: the marks fit the media box but
/// not the crop box, so the crop box grows to show them and the trim box stays.
#[test]
fn printer_marks_widen_crop_inside_media() {
    let mut doc = page_with(&[(b"MediaBox", [0.0, 0.0, 1000.0, 1000.0]), (b"CropBox", [200.0, 200.0, 800.0, 800.0])]);
    let marks = PrinterMarks::default();
    let reach = marks.reach();
    let widened = add_printer_marks(&mut doc, &[0], &marks, false).unwrap();
    assert_eq!(widened, vec![0]);
    assert_eq!(page_box(&doc, b"MediaBox"), Some(vec![0.0, 0.0, 1000.0, 1000.0]), "the media box already had room");
    let crop = page_box(&doc, b"CropBox").unwrap();
    assert_eq!(crop, vec![200.0 - reach, 200.0 - reach, 800.0 + reach, 800.0 + reach]);
    assert_eq!(page_box(&doc, b"TrimBox"), Some(vec![200.0, 200.0, 800.0, 800.0]));
}

/// #10755: a crop box near one edge of the media box: the media box grows there, but the page
/// shows only the marks' room more than it did, not what was cropped off on the other sides.
#[test]
fn printer_marks_keep_the_rest_of_a_cropped_page_hidden() {
    let mut doc = page_with(&[(b"MediaBox", [0.0, 0.0, 612.0, 792.0]), (b"CropBox", [150.0, 400.0, 450.0, 785.0])]);
    let marks = PrinterMarks::default();
    let room = marks.make_room.unwrap().max(marks.reach());
    add_printer_marks(&mut doc, &[0], &marks, false).unwrap();
    assert_eq!(page_box(&doc, b"CropBox"), Some(vec![150.0 - room, 400.0 - room, 450.0 + room, 785.0 + room]));
    assert_eq!(page_box(&doc, b"MediaBox"), Some(vec![0.0, 0.0, 612.0, 785.0 + room]), "the media box keeps what is hidden");
    assert_eq!(page_box(&doc, b"TrimBox"), Some(vec![150.0, 400.0, 450.0, 785.0]));
}

/// No trim box given: it defaults to the crop box, which widening moves. Running again with
/// replace must keep the trim box and the page size from the first run.
#[test]
fn printer_marks_rerun_keeps_trim() {
    let mut doc = page_with(&[(b"MediaBox", [0.0, 0.0, 612.0, 792.0])]);
    let marks = PrinterMarks::default();
    add_printer_marks(&mut doc, &[0], &marks, false).unwrap();
    let media = page_box(&doc, b"MediaBox");
    let crop = page_box(&doc, b"CropBox");
    assert_eq!(page_box(&doc, b"TrimBox"), Some(vec![0.0, 0.0, 612.0, 792.0]));
    assert_eq!(page_box(&doc, b"BleedBox"), Some(vec![0.0, 0.0, 612.0, 792.0]));
    let widened = add_printer_marks(&mut doc, &[0], &marks, true).unwrap();
    assert!(widened.is_empty(), "the page already has room");
    assert_eq!(page_box(&doc, b"MediaBox"), media, "the page did not grow again");
    assert_eq!(page_box(&doc, b"CropBox"), crop);
    assert_eq!(page_box(&doc, b"TrimBox"), Some(vec![0.0, 0.0, 612.0, 792.0]));
}

/// A trim box past the media box is clipped to it. Widening the media box must not let it
/// grow to what was written.
#[test]
fn printer_marks_keep_the_trim_box_in_effect() {
    let mut doc = page_with(&[(b"MediaBox", [0.0, 0.0, 100.0, 100.0]), (b"TrimBox", [-20.0, -20.0, 120.0, 120.0])]);
    add_printer_marks(&mut doc, &[0], &PrinterMarks::default(), false).unwrap();
    assert_eq!(page_box(&doc, b"TrimBox"), Some(vec![0.0, 0.0, 100.0, 100.0]));
}

/// Line weights and room out of range are refused, not clamped, and nothing past the largest
/// page a PDF can have is written.
#[test]
fn printer_marks_refuse_numbers_out_of_range() {
    let mut doc = page_with(&[(b"MediaBox", [0.0, 0.0, 612.0, 792.0])]);
    for line_weight in [-1.0, 0.0, 0.05, 5.0, 10_000.0, f64::NAN, f64::INFINITY] {
        assert!(add_printer_marks(&mut doc, &[0], &PrinterMarks { line_weight, ..PrinterMarks::default() }, false).is_err(), "{line_weight}");
    }
    for room in [-1.0, 289.0, 1e9, f64::NAN, f64::INFINITY] {
        assert!(add_printer_marks(&mut doc, &[0], &PrinterMarks { make_room: Some(room), ..PrinterMarks::default() }, false).is_err(), "{room}");
    }
    let mut big = page_with(&[(b"MediaBox", [0.0, 0.0, 14_400.0, 1000.0])]);
    assert!(add_printer_marks(&mut big, &[0], &PrinterMarks::default(), false).is_err());
    assert!(add_printer_marks(&mut big, &[0], &PrinterMarks { make_room: None, ..PrinterMarks::default() }, false).is_ok(), "left as it is");
}

/// Registration colour is the /All Separation, in the page's resources beside what it had.
#[test]
fn printer_marks_use_the_all_separation() {
    let mut doc = page_with(&[(b"MediaBox", [0.0, 0.0, 612.0, 792.0])]);
    add_printer_marks(&mut doc, &[0], &PrinterMarks::default(), false).unwrap();
    let page = pdfcraft_model::pages(&doc).swap_remove(0);
    let res = doc.resolve(page.dict.get(b"Resources").unwrap());
    let res = res.as_dict().unwrap();
    assert!(res.get(b"Font").is_some());
    let spaces = doc.resolve(res.get(b"ColorSpace").unwrap());
    let cs = doc.resolve(spaces.as_dict().unwrap().get(b"PCReg").unwrap());
    let cs = cs.as_array().unwrap();
    assert_eq!(cs[..3], [Object::name("Separation"), Object::name("All"), Object::name("DeviceCMYK")]);
    assert!(cs[3].as_dict().unwrap().int(b"FunctionType") == Some(2));
}
