// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer). Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.

//! Remove recognized text: the chosen pages lose their invisible text and keep the scan; a page
//! that cannot be cleared whole is named and left as it was; the run is one undo step.
//! Synthetic pages only.

use pdfcraft_engine::ocr::remove::{PageOutcome, REFUSED_WHY};
use pdfcraft_engine::{DocId, EditError, Session};
use pdfcraft_testkit::Pdf;

const PICTURE: &str = "q 200 0 0 100 0 0 cm /Im1 Do Q\n";

/// Four pages, each a scan picture: 1 with a layer marked as this app marks it, 2 with an
/// unmarked invisible layer (another program's), 3 with no text, 4 with invisible text drawn in
/// the same text object as text that shows.
fn scans() -> (Session, DocId) {
    let contents = [
        format!("{PICTURE}/OCR BMC BT /F1 12 Tf 3 Tr 20 20 Td (marked words) Tj ET EMC\n"),
        format!("{PICTURE}BT /F1 12 Tf 3 Tr 20 20 Td (other words) Tj ET\n"),
        PICTURE.to_string(),
        format!("{PICTURE}BT /F1 12 Tf 3 Tr 20 20 Td (hidden) Tj 0 Tr (shown) Tj ET\n"),
    ];
    let mut pdf = Pdf::new().obj("<< /Type /Catalog /Pages 2 0 R >>").obj("<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R 6 0 R] /Count 4 >>");
    for k in 0..4 {
        pdf = pdf.obj(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents {} 0 R /Resources << /Font << /F1 11 0 R >> /XObject << /Im1 12 0 R >> >> >>",
            7 + k
        ));
    }
    for c in &contents {
        pdf = pdf.stream("", c);
    }
    pdf = pdf
        .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
        .stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", "0");
    let mut s = Session::new();
    let id = s.open("scans.pdf", None, std::sync::Arc::new(pdf.build()), None).unwrap();
    (s, id)
}

fn outcomes(s: &Session, id: DocId) -> Vec<PageOutcome> {
    s.check_recognized_text(id, &[]).unwrap().pages.iter().map(|p| p.outcome).collect()
}

#[test]
fn a_check_says_what_each_page_holds_and_changes_nothing() {
    let (s, id) = scans();
    assert_eq!(
        outcomes(&s, id),
        [PageOutcome::Removed { this_app: true }, PageOutcome::Removed { this_app: false }, PageOutcome::NoRecognizedText, PageOutcome::Refused]
    );
    assert_eq!(s.get(id).unwrap().undo_depth(), 0);
}

#[test]
fn the_chosen_pages_lose_their_text_and_keep_the_scan() {
    let (mut s, id) = scans();
    let before: Vec<String> = (0..4).map(|p| format!("{:?}", s.get(id).unwrap().page_images(p))).collect();
    let report = s.remove_recognized_text(id, &[1, 0]).unwrap();
    assert_eq!(report.pages.iter().map(|p| p.page).collect::<Vec<_>>(), [0, 1], "page order, whatever order they were named in");
    assert_eq!(report.removed(), 2);
    let now = outcomes(&s, id);
    assert_eq!((now[0], now[1]), (PageOutcome::NoRecognizedText, PageOutcome::NoRecognizedText));
    for (page, placed) in before.iter().enumerate() {
        let images = s.get(id).unwrap().page_images(page);
        assert_eq!(images.len(), 1, "page {page} still draws its scan");
        assert_eq!(&format!("{:?}", images), placed, "page {page}: the scan is placed as it was");
    }
}

#[test]
fn pages_not_chosen_are_not_touched() {
    let (mut s, id) = scans();
    s.remove_recognized_text(id, &[0]).unwrap();
    assert_eq!(outcomes(&s, id)[1], PageOutcome::Removed { this_app: false });
}

#[test]
fn a_page_that_cannot_be_cleared_is_named_and_left_as_it_was() {
    let (mut s, id) = scans();
    let report = s.remove_recognized_text(id, &[]).unwrap();
    assert_eq!((report.removed(), report.refused(), report.without_text()), (2, 1, 1));
    assert_eq!(report.refused_pages(), [3]);
    assert_eq!(outcomes(&s, id)[3], PageOutcome::Refused, "the page keeps its invisible text");
    assert!(!REFUSED_WHY.is_empty());
}

#[test]
fn only_refused_pages_leave_no_undo_step() {
    let (mut s, id) = scans();
    let report = s.remove_recognized_text(id, &[2, 3]).unwrap();
    assert_eq!((report.removed(), report.refused()), (0, 1));
    assert_eq!(s.get(id).unwrap().undo_depth(), 0);
}

#[test]
fn the_whole_run_is_one_undo_step() {
    let (mut s, id) = scans();
    let before = outcomes(&s, id);
    s.remove_recognized_text(id, &[]).unwrap();
    assert_eq!(s.get(id).unwrap().undo_depth(), 1);
    s.undo(id).unwrap();
    assert_eq!(outcomes(&s, id), before);
}

#[test]
fn a_page_past_the_end_is_an_error() {
    let (mut s, id) = scans();
    assert!(matches!(s.remove_recognized_text(id, &[0, 4]), Err(EditError::Edit(pdfcraft_edit::EditError::NoSuchPage(4)))));
    assert_eq!(s.get(id).unwrap().undo_depth(), 0);
}

/// A report checked earlier makes the one edit that clears its removable pages, so a caller that
/// has already counted them need not plan them again; with nothing removable it makes none.
#[test]
fn a_checked_report_makes_the_edit_that_clears_its_removable_pages() {
    let (mut s, id) = scans();
    assert!(s.check_remove_allowed(id).is_ok());
    let none = s.check_recognized_text(id, &[2, 3]).unwrap();
    assert!(none.edit().is_none(), "no removable page, no edit");
    let report = s.check_recognized_text(id, &[0, 1, 2, 3]).unwrap();
    s.apply(id, report.edit().expect("two pages can be cleared")).unwrap();
    assert_eq!(outcomes(&s, id), [PageOutcome::NoRecognizedText, PageOutcome::NoRecognizedText, PageOutcome::NoRecognizedText, PageOutcome::Refused]);
    assert_eq!(s.get(id).unwrap().undo_depth(), 1, "one undo step");
}

/// A page tree the viewer reads one way and the editor another (an intermediate node without
/// `/Type`): the viewer shows one page, the editor's walk leads to two, and the first of those
/// has the invisible text. Nothing may be taken off a page other than the one shown.
#[test]
fn a_damaged_page_tree_refuses_removal_rather_than_clearing_another_page() {
    let page = "<< /Type /Page /Parent 3 0 R /MediaBox [0 0 200 100] /Contents 6 0 R /Resources << /Font << /F1 7 0 R >> >> >>";
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 2 >>")
        .obj("<< /Parent 2 0 R /Kids [4 0 R 5 0 R] /Count 2 >>")
        .obj(page)
        .obj(page)
        .stream("", "BT /F1 12 Tf 3 Tr 20 20 Td (words) Tj ET\n")
        .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
    let mut s = Session::new();
    let id = s.open("untyped.pdf", None, std::sync::Arc::new(pdf.build()), None).unwrap();
    assert_eq!(s.get(id).unwrap().info.pages.len(), 1, "the fixture still shows one page");
    let damaged = |e: EditError| assert!(e.to_string().contains("page tree is damaged"), "{e}");
    damaged(s.remove_recognized_text(id, &[0]).unwrap_err());
    damaged(s.check_remove_allowed(id).unwrap_err());
    // The edit on its own, as a caller that applies edits itself sends it.
    let edits = vec![pdfcraft_engine::Edit::RemoveInvisibleText { pages: vec![0] }];
    damaged(s.apply(id, pdfcraft_engine::Edit::Batch { label: "x".into(), edits }).unwrap_err());
    assert_eq!(outcomes(&s, id), [PageOutcome::Refused], "a check does not answer for another page");
    assert_eq!(s.get(id).unwrap().undo_depth(), 0);
}

/// Checking and clearing a long document finds its pages in one walk of the page tree. Finding
/// each page on its own grew with the square of the page count. The limit is far above what one
/// walk takes and below what a walk per page does.
#[test]
fn a_long_document_is_checked_and_cleared_in_proportion_to_its_pages() {
    const PAGES: usize = 2000;
    let kids: String = (0..PAGES).map(|k| format!("{} 0 R ", 5 + k)).collect();
    let mut pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj(format!("<< /Type /Pages /Kids [{kids}] /Count {PAGES} /MediaBox [0 0 200 100] /Resources << /Font << /F1 4 0 R >> >> >>"))
        .stream("", "BT /F1 12 Tf 3 Tr 20 20 Td (words) Tj ET\n")
        .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
    for _ in 0..PAGES {
        pdf = pdf.obj("<< /Type /Page /Parent 2 0 R /Contents 3 0 R >>");
    }
    let mut s = Session::new();
    let id = s.open("long.pdf", None, std::sync::Arc::new(pdf.build()), None).unwrap();
    let start = std::time::Instant::now();
    let report = s.check_recognized_text(id, &[]).unwrap();
    let checked = start.elapsed();
    assert_eq!(report.removed(), PAGES);
    let start = std::time::Instant::now();
    assert_eq!(s.remove_recognized_text(id, &[]).unwrap().removed(), PAGES);
    let removed = start.elapsed();
    println!("{PAGES} pages: checked in {checked:?}, cleared in {removed:?}");
    let limit = std::time::Duration::from_secs(5);
    assert!(checked < limit && removed < limit, "{PAGES} pages: checked in {checked:?}, cleared in {removed:?}");
}

/// The pages found for a check answer only for the document as it was: after a change they say
/// nothing can go rather than describe content that is gone.
#[test]
fn pages_found_before_a_change_are_not_read_after_it() {
    let (mut s, id) = scans();
    let found = s.recognized_text_pages(id).unwrap();
    assert_eq!(s.recognized_text_on(&found, 1), PageOutcome::Removed { this_app: false });
    assert_eq!(s.recognized_text_on(&found, 2), PageOutcome::NoRecognizedText);
    assert_eq!(s.recognized_text_on(&found, 4), PageOutcome::Refused, "past the end");
    s.remove_recognized_text(id, &[0]).unwrap();
    assert_eq!(s.recognized_text_on(&found, 2), PageOutcome::Refused);
    let again = s.recognized_text_pages(id).unwrap();
    assert_eq!(s.recognized_text_on(&again, 0), PageOutcome::NoRecognizedText);
}

/// One scan page whose object numbers have gaps (unreferenced objects between the used ones), so
/// a full save that compacts the file renumbers the page, its content and its resources.
fn gappy() -> (Session, DocId) {
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [5 0 R] /Count 1 >>")
        .obj("(unused)")
        .obj("(unused)")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 8 0 R /Resources << /Font << /F1 9 0 R >> /XObject << /Im1 10 0 R >> >> >>")
        .obj("(unused)")
        .obj("(unused)")
        .stream("", format!("{PICTURE}BT /F1 12 Tf 3 Tr 20 20 Td (words) Tj ET\n"))
        .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
        .stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", "0");
    let mut s = Session::new();
    let id = s.open("gappy.pdf", None, std::sync::Arc::new(pdf.build()), None).unwrap();
    (s, id)
}

/// A full save replaces the object graph without touching the pages' content, so pages found
/// before it must not be read against the graph it made.
#[test]
fn pages_found_before_a_full_save_are_not_read_after_it() {
    let (mut s, id) = gappy();
    let found = s.recognized_text_pages(id).unwrap();
    assert_eq!(s.recognized_text_on(&found, 0), PageOutcome::Removed { this_app: false });
    let saved = s.save_full_bytes(id).unwrap();
    s.mark_saved(id, saved, None).unwrap();
    assert_eq!(s.recognized_text_on(&found, 0), PageOutcome::Refused, "found in the graph the save replaced");
    let again = s.recognized_text_pages(id).unwrap();
    assert_eq!(s.recognized_text_on(&again, 0), PageOutcome::Removed { this_app: false }, "found again after it");
}
