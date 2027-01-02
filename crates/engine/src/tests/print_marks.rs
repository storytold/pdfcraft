//! Printer's marks on the printed copy only (Acrobat's Marks and Bleeds).

use super::*;

fn marks() -> PrinterMarks {
    PrinterMarks { label: "proof.pdf".into(), date: "2026-11-12".into(), ..PrinterMarks::default() }
}

fn actual(pages: Vec<usize>) -> print::Settings {
    print::Settings { pages, layout: print::Layout::Size(print::SizeMode::Actual), ..Default::default() }
}

/// The pixels on the first sheet that aren't white.
fn inked(bytes: Vec<u8>) -> usize {
    let (_, _, rgba) = printed_pixels(bytes);
    rgba.as_chunks::<4>().0.iter().filter(|p| p[0] < 200 || p[1] < 200 || p[2] < 200).count()
}

fn sheet_texts(bytes: Vec<u8>) -> Vec<String> {
    let mut s = Session::new();
    let id = s.open("sheets.pdf", None, Arc::new(bytes), None).unwrap();
    page_texts(&s, id)
}

#[test]
fn printer_marks_go_on_the_printed_sheets_and_not_the_document() {
    let (s, id) = session_with(3);
    let before = s.get(id).unwrap().bytes.clone();
    let plain = s.print_pdf(id, &actual(vec![1])).unwrap();
    let marked = s.print_pdf_marked(id, &actual(vec![1]), Some(&marks())).unwrap();
    assert!(inked(marked.clone()) > inked(plain.clone()) + 200, "trim and bleed marks, targets and colour bars are drawn");
    let texts = sheet_texts(marked);
    assert!(texts[0].contains("proof.pdf") && texts[0].contains("2 of 3") && texts[0].contains("2026-11-12"), "{texts:?}");
    assert!(!sheet_texts(plain)[0].contains("2 of 3"));
    let doc = s.get(id).unwrap();
    assert!(Arc::ptr_eq(&doc.bytes, &before) && !doc.dirty, "the document itself is untouched");
}

/// Each printed page carries its own place in the document, in the order printed, a page
/// printed twice included.
#[test]
fn each_printed_page_is_marked_with_its_own_number() {
    let (s, id) = session_with(4);
    let texts = sheet_texts(s.print_pdf_marked(id, &actual(vec![2, 0, 2]), Some(&marks())).unwrap());
    assert_eq!(texts.len(), 3, "{texts:?}");
    for (text, page) in texts.iter().zip(["3 of 4", "1 of 4", "3 of 4"]) {
        assert_eq!(text.matches(" of 4").count(), 1, "{texts:?}");
        assert!(text.contains(page), "{page}: {texts:?}");
    }
}

#[test]
fn marks_the_document_already_has_are_replaced_on_paper() {
    let (mut s, id) = session_with(2);
    let old = PrinterMarks { label: "old.pdf".into(), date: "2020-01-01".into(), ..PrinterMarks::default() };
    s.apply(id, Edit::AddPrinterMarks { pages: vec![0], settings: old, replace: true }).unwrap();
    let texts = sheet_texts(s.print_pdf_marked(id, &actual(vec![0]), Some(&marks())).unwrap());
    assert!(texts[0].contains("proof.pdf") && texts[0].contains("2026-11-12"), "the print's marks: {texts:?}");
    assert!(!texts[0].contains("old.pdf") && !texts[0].contains("2020-01-01"), "the document's marks are replaced: {texts:?}");
}

#[test]
fn printer_marks_are_refused_for_a_print_as_pictures() {
    let (s, id) = session_with(1);
    let raster = Some(print::Raster { dpi: 72.0, grayscale: false, black_only: false, colour: None });
    let settings = print::Settings { raster, ..actual(vec![0]) };
    assert!(matches!(s.print_pdf_marked(id, &settings, Some(&marks())), Err(EditError::Print(m)) if m.contains("as_image")));
    assert!(s.print_pdf_marked(id, &settings, None).is_ok());
}

/// Form fields only prints the fields and the marks, without the page content or comments.
#[test]
fn printer_marks_print_with_form_fields_only() {
    let mut s = Session::new();
    let id = s.open("fields.pdf", None, Arc::new(print_content_pdf()), None).unwrap();
    let marks = PrinterMarks { color_bars: false, registration: false, ..marks() };
    let settings = print::Settings { paper: (300.0, 600.0), content: print::Content::FormFieldsOnly, ..actual(vec![0]) };
    let bytes = s.print_pdf_marked(id, &settings, Some(&marks)).unwrap();
    assert!(sheet_texts(bytes.clone())[0].contains("1 of 1"), "the page information line prints");
    let (_, _, rgba) = printed_pixels(bytes);
    let count = |c: [u8; 3]| rgba.as_chunks::<4>().0.iter().filter(|p| p[..3].iter().zip(c).all(|(&a, b)| a.abs_diff(b) < 40)).count();
    assert!(count([0, 255, 0]) > 5000, "the field prints");
    assert_eq!((count([0, 0, 255]), count([255, 0, 0]), count([255, 255, 0])), (0, 0, 0), "no page content, stamp or comment");
    let plain = s.print_pdf(id, &settings).unwrap();
    let (with, without) = (inked(s.print_pdf_marked(id, &settings, Some(&marks)).unwrap()), inked(plain));
    assert!(with > without + 100, "trim and bleed marks print: {with} inked pixels, {without} without marks");
}

/// A trim box off the page's middle needs other room on each side: the page is found in that room
/// whichever way it is turned, in displayed points.
#[test]
fn the_page_is_found_in_the_room_the_marks_add() {
    let marks = PrinterMarks { bleed: false, registration: false, color_bars: false, page_info: false, ..marks() };
    for (unit, rotate) in [(1.0, 0), (1.0, 90), (1.0, 180), (1.0, 270), (2.0, 90)] {
        let pdf = format!(
            "%PDF-1.7\n\
             1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
             2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
             3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /TrimBox [36 18 600 782] /Rotate {rotate} /UserUnit {unit} >> endobj\n\
             trailer << /Root 1 0 R /Size 4 >>\n"
        );
        let mut s = Session::new();
        let id = s.open("trim.pdf", None, Arc::new(pdf.into_bytes()), None).unwrap();
        let page = s.check_printer_marks(id, &[0], &marks).unwrap()[0];
        let (w, h) = if rotate % 180 == 0 { (612.0 * unit, 792.0 * unit) } else { (792.0 * unit, 612.0 * unit) };
        assert!(page.size.0 > w + 1.0 && page.size.1 > h + 1.0, "the marks widen the page: {page:?}");
        // The unturned page gets 18 pt below it, 24 to the right, 26 above and none to the left.
        let (x, y) = match rotate {
            90 => (18.0, 24.0),
            180 => (24.0, 26.0),
            270 => (26.0, 0.0),
            _ => (0.0, 18.0),
        };
        let (x, y) = (x * unit, y * unit);
        assert!((page.offset.0 - x).abs() < 1e-6 && (page.offset.1 - y).abs() < 1e-6, "turned {rotate}, unit {unit}: {page:?}");
    }
}
