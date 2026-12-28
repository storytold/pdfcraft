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

/// Print as Image pages keep a page size that is not a whole number of pixels.
#[test]
fn print_as_image_pages_keep_a_fractional_page_size() {
    // 611.2 pt at 72 dpi is 612 whole pixels: the picture page must still be 611.2 pt wide, or
    // a move that fits the page as reported overflows the paper as printed.
    let pdf = "%PDF-1.7\n\
        1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
        2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
        3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 611.2 300.4] >> endobj\n\
        trailer << /Root 1 0 R >>\n%%EOF";
    let mut s = Session::new();
    let id = s.open("fraction.pdf", None, Arc::new(pdf.as_bytes().to_vec()), None).unwrap();
    let raster = print::Raster { dpi: 72.0, grayscale: false, black_only: false, colour: None };
    let bytes = crate::print_raster::rasterize(s.get(id).unwrap(), &[0], &raster, print::Content::Document).unwrap();
    let cos = pdfcraft_cos::Document::open(Arc::new(bytes)).unwrap();
    let (w, h) = pdfcraft_model::pages(&cos)[0].display_size(&cos);
    assert!((w - 611.2).abs() < 0.01 && (h - 300.4).abs() < 0.01, "picture page is {w} x {h}");
}

/// Print as Image keeps every page its own size when one page is too large to render at the
/// asked resolution: only that page renders at a lower one, so the small page neither prints
/// enlarged nor loses its resolution.
#[test]
fn print_as_image_keeps_page_sizes_when_one_page_lowers_the_resolution() {
    let pdf = "%PDF-1.7\n\
        1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
        2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >> endobj\n\
        3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] >> endobj\n\
        4 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 8000 100] >> endobj\n\
        trailer << /Root 1 0 R >>\n%%EOF";
    let mut s = Session::new();
    let id = s.open("sizes.pdf", None, Arc::new(pdf.as_bytes().to_vec()), None).unwrap();
    let raster = print::Raster { dpi: 300.0, grayscale: false, black_only: false, colour: None };
    let bytes = crate::print_raster::rasterize(s.get(id).unwrap(), &[0, 1], &raster, print::Content::Document).unwrap();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let cos = pdfcraft_cos::Document::open(Arc::new(bytes)).unwrap();
    let sizes: Vec<(f64, f64)> = pdfcraft_model::pages(&cos).iter().map(|p| p.display_size(&cos)).collect();
    for (got, want) in sizes.iter().zip([(200.0, 300.0), (8000.0, 100.0)]) {
        assert!((got.0 - want.0).abs() < 2.0 && (got.1 - want.1).abs() < 2.0, "printed {sizes:?}, pages are {want:?}");
    }
    // The small page keeps the resolution asked for: 200 pt at 300 dpi is about 833 pixels wide,
    // not the 74 dpi the 8000 pt page is capped to.
    let widths: Vec<u32> = text.split("/Width ").skip(1).filter_map(|t| t.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()).collect();
    assert!(widths.iter().any(|w| (833..=835).contains(w)), "image widths {widths:?}");
}
