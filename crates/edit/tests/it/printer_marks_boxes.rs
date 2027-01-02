//! Printer marks and the page boxes: the marks must show inside the crop box, and running
//! again must not move the trim box or grow the page.

use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, Object, SaveOptions, write_full};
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

/// Marks and their room are in points: a page whose boxes count in units of two points gets the
/// same marks and the same size as that page with boxes in points.
#[test]
fn printer_marks_are_as_large_on_a_page_with_a_user_unit() {
    let marked = |unit: f64| {
        let boxes =
            [(&b"MediaBox"[..], [0.0, 0.0, 1224.0, 1584.0]), (b"TrimBox", [60.0, 60.0, 1164.0, 1524.0]), (b"BleedBox", [20.0, 20.0, 1204.0, 1564.0])];
        let mut doc = page_with(&boxes.map(|(key, r)| (key, r.map(|v| v / unit))));
        let page = pdfcraft_model::pages(&doc).swap_remove(0).obj;
        doc.update_dict(page, |d| d.set(b"UserUnit".to_vec(), Object::Real(unit))).unwrap();
        add_printer_marks(&mut doc, &[0], &PrinterMarks::default(), false).unwrap();
        let shown = [&b"MediaBox"[..], b"CropBox", b"TrimBox"].map(|key| page_box(&doc, key).unwrap().iter().map(|v| v * unit).collect::<Vec<_>>());
        (shown, spaces_and_content(&doc).1)
    };
    let (points, in_points) = marked(1.0);
    let (units, in_units) = marked(2.0);
    assert!(points[0][2] > 1224.0, "made room: {points:?}");
    assert_eq!(units, points);
    assert!(in_units.contains("0.5 0 0 0.5 0 0 cm"), "{in_units}");
    assert_eq!(in_units.replace("0.5 0 0 0.5 0 0 cm", "1 0 0 1 0 0 cm"), in_points);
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

/// The colour spaces in page 0's resources, and its page content.
fn spaces_and_content(doc: &Document) -> (Dict, String) {
    let page = pdfcraft_model::pages(doc).swap_remove(0);
    let res = doc.resolve(page.dict.get(b"Resources").unwrap());
    let spaces = doc.resolve(res.as_dict().unwrap().get(b"ColorSpace").unwrap());
    let contents = doc.resolve(page.dict.get(b"Contents").unwrap());
    let streams = contents.as_array().map(|a| a.to_vec()).unwrap_or_else(|| vec![(*contents).clone()]);
    let content = streams.iter().map(|s| match &*doc.resolve(s) {
        Object::Stream(s) => String::from_utf8_lossy(&s.decoded().unwrap()).into_owned(),
        _ => String::new(),
    });
    let content = content.collect();
    (spaces.as_dict().unwrap().clone(), content)
}

/// A page whose artwork already names a colour space `PCReg` keeps it, own or inherited: the marks
/// take another name, and the same one again when they are replaced or the file is saved and
/// marked anew.
#[test]
fn printer_marks_leave_a_color_space_of_the_same_name_alone() {
    for inherited in [false, true] {
        let mut doc = page_with(&[(b"MediaBox", [0.0, 0.0, 612.0, 792.0])]);
        let mut spaces = Dict::new();
        spaces.set(b"PCReg".to_vec(), Object::name("DeviceRGB"));
        let mut res = Dict::new();
        res.set(b"ColorSpace".to_vec(), Object::Dict(spaces));
        let page = pdfcraft_model::pages(&doc).swap_remove(0).obj;
        let holder = if inherited { doc.get(page).as_dict().unwrap().reference(b"Parent").unwrap() } else { page };
        doc.update_dict(holder, |d| d.set(b"Resources".to_vec(), Object::Dict(res))).unwrap();

        add_printer_marks(&mut doc, &[0], &PrinterMarks::default(), false).unwrap();
        for run in 0..3 {
            let (spaces, content) = spaces_and_content(&doc);
            assert_eq!(spaces.get(b"PCReg"), Some(&Object::name("DeviceRGB")), "inherited {inherited}, run {run}");
            assert_eq!(spaces.len(), 2, "one name for the marks: inherited {inherited}, run {run}");
            assert_eq!(doc.resolve(spaces.get(b"PCReg_1").unwrap()).as_array().unwrap()[1], Object::name("All"));
            assert!(content.contains("/PCReg_1 CS 1 SCN /PCReg_1 cs 1 scn"), "{content}");
            assert!(!content.contains("/PCReg "), "the marks don't draw in the page's own colour space: {content}");
            if run == 1 {
                let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
                doc = Document::open(Arc::new(bytes)).unwrap();
            }
            add_printer_marks(&mut doc, &[0], &PrinterMarks::default(), true).unwrap();
        }
    }
}

/// With `PCReg_1` taken too, the marks go on to the next free name.
#[test]
fn printer_marks_pass_over_every_taken_name() {
    let mut doc = page_with(&[(b"MediaBox", [0.0, 0.0, 612.0, 792.0])]);
    let mut spaces = Dict::new();
    spaces.set(b"PCReg".to_vec(), Object::name("DeviceRGB"));
    spaces.set(b"PCReg_1".to_vec(), Object::name("DeviceGray"));
    set_resource(&mut doc, b"ColorSpace", spaces);
    add_printer_marks(&mut doc, &[0], &PrinterMarks::default(), false).unwrap();
    let (spaces, content) = spaces_and_content(&doc);
    assert_eq!(spaces.get(b"PCReg_1"), Some(&Object::name("DeviceGray")));
    assert!(spaces.contains(b"PCReg_2") && content.contains("/PCReg_2 CS"), "{content}");
}

/// The page information line's font leaves the page's own font of the same name alone, and no
/// font is added when there is no such line.
#[test]
fn printer_marks_leave_a_font_of_the_same_name_alone() {
    let mut symbol = Dict::new();
    for (key, value) in [("Type", "Font"), ("Subtype", "Type1"), ("BaseFont", "Symbol")] {
        symbol.set(key.as_bytes().to_vec(), Object::name(value));
    }
    for page_info in [true, false] {
        let mut doc = page_with(&[(b"MediaBox", [0.0, 0.0, 612.0, 792.0])]);
        let mut fonts = Dict::new();
        fonts.set(b"PCHelv".to_vec(), Object::Dict(symbol.clone()));
        set_resource(&mut doc, b"Font", fonts);
        let marks = PrinterMarks { page_info, ..PrinterMarks::default() };
        for replace in [false, true] {
            add_printer_marks(&mut doc, &[0], &marks, replace).unwrap();
            let page = pdfcraft_model::pages(&doc).swap_remove(0);
            let res = doc.resolve(page.dict.get(b"Resources").unwrap());
            let fonts = doc.resolve(res.as_dict().unwrap().get(b"Font").unwrap());
            let fonts = fonts.as_dict().unwrap();
            assert_eq!(fonts.get(b"PCHelv"), Some(&Object::Dict(symbol.clone())), "page_info {page_info}");
            assert_eq!(fonts.len(), 1 + usize::from(page_info), "page_info {page_info}, replace {replace}");
            let (_, content) = spaces_and_content(&doc);
            assert_eq!(content.contains("BT /PCHelv_1 7 Tf"), page_info, "{content}");
            assert!(!content.contains("/PCHelv "), "{content}");
        }
    }
}

/// Thousands of names for one large colour space are told apart without copying it for each.
#[test]
fn printer_marks_look_at_many_names_for_one_large_color_space_quickly() {
    let mut doc = page_with(&[(b"MediaBox", [0.0, 0.0, 612.0, 792.0])]);
    let mut tint = Dict::new();
    tint.set(b"C0".to_vec(), Object::Array(vec![Object::Int(0); 60_000]));
    let names = ["Separation", "All", "DeviceCMYK"].map(Object::name);
    let large = doc.add(Object::Array(names.into_iter().chain([Object::Dict(tint)]).collect()));
    let mut spaces = Dict::new();
    spaces.set(b"PCReg".to_vec(), Object::Ref(large));
    for k in 1..10_000 {
        spaces.set(format!("PCReg_{k}").into_bytes(), Object::Ref(large));
    }
    set_resource(&mut doc, b"ColorSpace", spaces);
    let started = std::time::Instant::now();
    add_printer_marks(&mut doc, &[0], &PrinterMarks::default(), false).unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(5), "took {:?}", started.elapsed());
    assert!(spaces_and_content(&doc).0.contains(b"PCReg_10000"));
}

/// Give page 0 resources holding only `entries` under `key`.
fn set_resource(doc: &mut Document, key: &[u8], entries: Dict) {
    let mut res = Dict::new();
    res.set(key.to_vec(), Object::Dict(entries));
    let page = pdfcraft_model::pages(doc).swap_remove(0).obj;
    doc.update_dict(page, |d| d.set(b"Resources".to_vec(), Object::Dict(res))).unwrap();
}
