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
