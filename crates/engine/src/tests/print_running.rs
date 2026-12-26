//! A header and footer on the printed copy only.

use super::*;

fn actual(pages: Vec<usize>) -> print::Settings {
    print::Settings { pages, layout: print::Layout::Size(print::SizeMode::Actual), ..Default::default() }
}

fn footer(text: &str) -> HeaderFooter {
    let mut hf = HeaderFooter::default();
    hf.text[4] = text.into();
    hf
}

fn sheet_texts(bytes: Vec<u8>) -> Vec<String> {
    let mut s = Session::new();
    let id = s.open("sheets.pdf", None, Arc::new(bytes), None).unwrap();
    page_texts(&s, id)
}

#[test]
fn a_footer_goes_on_the_printed_sheets_and_not_the_document() {
    let (s, id) = session_with(3);
    let before = s.get(id).unwrap().bytes.clone();
    let printed = s.print_pdf_with(id, &actual(vec![2, 1]), None, Some(&footer("Proof copy <<1 of n>>"))).unwrap();
    let texts = sheet_texts(printed);
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(texts[0].contains("Proof copy 2 of 3") && texts[1].contains("Proof copy 1 of 3"), "numbered in document order: {texts:?}");
    assert!(!sheet_texts(s.print_pdf(id, &actual(vec![2])).unwrap())[0].contains("Proof copy"));
    let doc = s.get(id).unwrap();
    assert!(Arc::ptr_eq(&doc.bytes, &before) && !doc.dirty, "the document itself is untouched");
}

#[test]
fn a_footer_is_refused_for_a_print_as_pictures_unless_it_has_no_text() {
    let (s, id) = session_with(1);
    let raster = Some(print::Raster { dpi: 72.0, grayscale: false, black_only: false, colour: None });
    let settings = print::Settings { raster, ..actual(vec![0]) };
    assert!(matches!(s.print_pdf_with(id, &settings, None, Some(&footer("Proof"))), Err(EditError::Print(m)) if m.contains("as_image")));
    assert!(s.print_pdf_with(id, &settings, None, Some(&footer("  "))).is_ok(), "a footer with no text prints nothing");
}

/// Under Form fields only the page content is left out, but the footer prints with the fields
/// and the printer marks.
#[test]
fn a_footer_prints_with_form_fields_only_and_printer_marks() {
    let mut s = Session::new();
    let id = s.open("fields.pdf", None, Arc::new(print_content_pdf()), None).unwrap();
    let marks = PrinterMarks { label: "fields.pdf".into(), color_bars: false, registration: false, ..PrinterMarks::default() };
    let settings = print::Settings { paper: (300.0, 600.0), content: print::Content::FormFieldsOnly, ..actual(vec![0]) };
    let bytes = s.print_pdf_with(id, &settings, Some(&marks), Some(&footer("Proof copy"))).unwrap();
    assert!(sheet_texts(bytes.clone())[0].contains("Proof copy"), "the footer prints");
    let (_, _, rgba) = printed_pixels(bytes);
    let count = |c: [u8; 3]| rgba.as_chunks::<4>().0.iter().filter(|p| p[..3].iter().zip(c).all(|(&a, b)| a.abs_diff(b) < 40)).count();
    assert!(count([0, 255, 0]) > 5000, "the field prints");
    assert_eq!(count([0, 0, 255]), 0, "no page content");
}

/// The check before printing stamps the footer as the print does: with form fields only, on the
/// fields alone, so page content too deeply marked to stamp over does not refuse that print.
#[test]
fn the_footer_check_follows_form_fields_only() {
    let old = "0 0 1 rg 0 300 100 100 re f";
    let deep = format!("{}{}", "/Span BMC\n".repeat(10_001), "EMC\n".repeat(10_001));
    let pdf = String::from_utf8(print_content_pdf()).unwrap();
    let pdf = pdf.replacen(&format!("/Length {} >> stream\n{old}", old.len()), &format!("/Length {} >> stream\n{deep}", deep.len()), 1);
    let mut s = Session::new();
    let id = s.open("deep.pdf", None, Arc::new(pdf.into_bytes()), None).unwrap();
    let running = footer("Proof copy");
    let refused = s.check_header_footer(id, &[0], &running, print::Content::Document);
    assert!(matches!(refused, Err(RunningRefusal::Other(_))), "the page content is refused, not as too wide: {refused:?}");
    assert!(s.check_header_footer(id, &[0], &running, print::Content::FormFieldsOnly).is_ok(), "the fields alone are not");
}

/// A header and footer with no text prints nothing, so the check passes it as the print does.
#[test]
fn the_footer_check_passes_a_blank_header_and_footer() {
    let mut s = Session::new();
    let id = s.open("a.pdf", None, Arc::new(print_content_pdf()), None).unwrap();
    let blank = HeaderFooter::default();
    assert!(s.check_header_footer(id, &[0], &blank, print::Content::Document).is_ok());
    assert!(s.print_pdf_with(id, &actual(vec![0]), None, Some(&blank)).is_ok());
}

/// A line that would run off a narrow page is refused, by the check and the print alike, before
/// the document changes: the preview doesn't show the text, so a clipped line would be found
/// only on paper. The same footer fits a page wide enough for it.
#[test]
fn a_footer_line_wider_than_the_page_is_refused() {
    let pdf = "%PDF-1.7\n\
        1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
        2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >> endobj\n\
        3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >> endobj\n\
        4 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 120 300] >> endobj\n\
        trailer << /Root 1 0 R >>\n%%EOF";
    let mut s = Session::new();
    let id = s.open("narrow.pdf", None, Arc::new(pdf.as_bytes().to_vec()), None).unwrap();
    let before = s.get(id).unwrap().bytes.clone();
    // Short as typed; the expanded date and numbers make it about 230 pt at 10 pt.
    let mut long = footer("Printed <<mmmm d, yyyy>> page <<Page 1 of n>>");
    long.font_size = 10.0;
    long.margins = [36.0, 36.0, 0.0, 0.0];
    for slot in [3, 4, 5] {
        let mut hf = HeaderFooter { text: Default::default(), ..long.clone() };
        hf.text[slot] = long.text[4].clone();
        let wide = |m: &str| m.contains("page 2") && m.contains("wide");
        let checked = s.check_header_footer(id, &[1], &hf, print::Content::Document);
        assert!(matches!(&checked, Err(RunningRefusal::TooWide(m)) if wide(m)), "slot {slot}: checked as too wide: {checked:?}");
        let printed = s.print_pdf_with(id, &actual(vec![1]), None, Some(&hf)).map(|_| ());
        assert!(matches!(printed, Err(EditError::Edit(pdfcraft_edit::EditError::Invalid(m))) if wide(&m)), "slot {slot}: printed");
        assert!(s.print_pdf_with(id, &actual(vec![0]), None, Some(&hf)).is_ok(), "slot {slot}: fits the wide page");
    }
    let doc = s.get(id).unwrap();
    assert!(Arc::ptr_eq(&doc.bytes, &before) && !doc.dirty, "the document itself is untouched");
}

/// A line that would print above or below a short page is refused by the check and the print
/// alike, not as too wide (it is not), and the same header or footer fits a page tall enough.
#[test]
fn a_header_or_footer_line_off_a_short_page_is_refused() {
    let pdf = "%PDF-1.7\n\
        1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
        2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >> endobj\n\
        3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >> endobj\n\
        4 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 20] >> endobj\n\
        trailer << /Root 1 0 R >>\n%%EOF";
    let mut s = Session::new();
    let id = s.open("short.pdf", None, Arc::new(pdf.as_bytes().to_vec()), None).unwrap();
    // The 0.5 in default margins put a footer's baseline at 36 pt and a header's below 0.
    for slot in [1, 4] {
        let mut hf = HeaderFooter::default();
        hf.text[slot] = "Proof".into();
        let off = |m: &str| m.contains("page 2") && m.contains("above or below");
        let checked = s.check_header_footer(id, &[1], &hf, print::Content::Document);
        assert!(matches!(&checked, Err(RunningRefusal::OffPage(m)) if off(m)), "slot {slot}: checked: {checked:?}");
        let printed = s.print_pdf_with(id, &actual(vec![1]), None, Some(&hf)).map(|_| ());
        assert!(matches!(printed, Err(EditError::Edit(pdfcraft_edit::EditError::Invalid(m))) if off(&m)), "slot {slot}: printed");
        assert!(s.check_header_footer(id, &[0], &hf, print::Content::Document).is_ok(), "slot {slot}: fits the tall page");
        assert!(s.print_pdf_with(id, &actual(vec![0]), None, Some(&hf)).is_ok(), "slot {slot}: prints on the tall page");
    }
}

#[test]
fn a_header_or_footer_with_text_is_refused_for_a_selected_area_before_any_output() {
    let (s, id) = session_with(1);
    let settings = print::Settings { area: Some([10.0, 10.0, 100.0, 100.0]), ..actual(vec![0]) };
    assert_eq!(s.print_pdf_with(id, &settings, None, Some(&footer("Proof"))), Err(EditError::RunningWithArea));
}

#[test]
fn a_header_or_footer_with_no_text_still_prints_a_selected_area() {
    let (s, id) = session_with(1);
    let settings = print::Settings { area: Some([10.0, 10.0, 100.0, 100.0]), ..actual(vec![0]) };
    assert!(s.print_pdf_with(id, &settings, None, Some(&footer("  "))).is_ok());
    assert!(s.print_pdf_with(id, &settings, None, None).is_ok());
}
