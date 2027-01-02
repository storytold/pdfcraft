//! Structure tags panel: marking leftover untagged content as artifacts.

use crate::support::AppHarness as _;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

/// A tagged page with one tagged rectangle and one rectangle no tag claims.
const LEFTOVER: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 5 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /StructParents 0 >> endobj
4 0 obj << /Length 65 >> stream
/Figure << /MCID 0 >> BDC 100 100 50 30 re f EMC 10 10 20 20 re f
endstream endobj
5 0 obj << /Type /StructTreeRoot /K 6 0 R /ParentTree 8 0 R >> endobj
6 0 obj << /S /Document /P 5 0 R /K [7 0 R] >> endobj
7 0 obj << /S /P /P 6 0 R /Pg 3 0 R /K 0 >> endobj
8 0 obj << /Nums [0 [7 0 R]] >> endobj
trailer << /Root 1 0 R >>
%%EOF";

/// A tagged page whose only untagged content is in a form that also holds MCID-marked content.
const MIXED_FORM: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 5 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /StructParents 0 /Resources << /XObject << /Fm 9 0 R >> >> >> endobj
4 0 obj << /Length 55 >> stream
/Figure << /MCID 0 >> BDC 100 100 50 30 re f EMC /Fm Do
endstream endobj
5 0 obj << /Type /StructTreeRoot /K 6 0 R /ParentTree 8 0 R >> endobj
6 0 obj << /S /Document /P 5 0 R /K [7 0 R] >> endobj
7 0 obj << /S /P /P 6 0 R /Pg 3 0 R /K 0 >> endobj
8 0 obj << /Nums [0 [7 0 R]] >> endobj
9 0 obj << /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Length 50 >> stream
/P << /MCID 1 >> BDC 0 0 5 5 re f EMC 5 5 5 5 re f
endstream endobj
trailer << /Root 1 0 R >>
%%EOF";

fn open() -> Harness<'static, pdfcraft_ui_egui::PdfCraftApp> {
    open_pdf(LEFTOVER)
}

fn open_pdf(pdf: &'static [u8]) -> Harness<'static, pdfcraft_ui_egui::PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "leftover.pdf", None, pdf.to_vec()).unwrap();
        app
    });
    h.run_steps(4);
    assert!(h.execute("a11y.tags"));
    h.run_steps(2);
    h
}

fn leftover(h: &Harness<'static, pdfcraft_ui_egui::PdfCraftApp>) -> usize {
    let s = h.state();
    s.session.get(s.views[0].id).unwrap().untagged_artifacts(&[]).unwrap().sequences
}

#[test]
fn tags_panel_marks_leftover_untagged_content_as_artifacts() {
    let mut h = open();
    assert!(leftover(&h) > 0, "the page starts with untagged content");
    h.get_by_label("Mark untagged content as artifacts").click();
    h.run_steps(3);
    assert_eq!(leftover(&h), 0, "nothing untagged is left");
    let notice = crate::support::shown_notice(&h).unwrap_or_default();
    assert_eq!(notice.lines().next(), Some("Marked 1 piece of untagged content as an artifact"), "the notice counts the one piece in the singular");
    assert!(notice.contains("assistive technology"), "the notice keeps the plan's notes: {notice}");
    let s = h.state();
    assert_eq!(s.session.get(s.views[0].id).unwrap().can_undo(), Some("Mark untagged content as artifacts"));
}

#[test]
fn tags_panel_says_so_when_no_untagged_content_qualifies() {
    let mut h = open();
    h.get_by_label("Mark untagged content as artifacts").click();
    h.run_steps(3);
    let depth = {
        let s = h.state();
        s.session.get(s.views[0].id).unwrap().undo_depth()
    };
    h.get_by_label("Mark untagged content as artifacts").click();
    h.run_steps(3);
    let s = h.state();
    assert_eq!(s.session.get(s.views[0].id).unwrap().undo_depth(), depth, "the second click made no edit");
    assert_eq!(s.session.get(s.views[0].id).unwrap().can_undo(), Some("Mark untagged content as artifacts"));
    assert!(h.query_by_label_contains("Nothing was marked").is_some(), "the panel reports that nothing qualified");
}

#[test]
fn tags_panel_says_what_was_left_when_nothing_qualifies() {
    let mut h = open_pdf(MIXED_FORM);
    h.get_by_label("Mark untagged content as artifacts").click();
    h.run_steps(3);
    let notice = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(notice.starts_with("Nothing was marked."), "{notice}");
    assert!(notice.contains("beside unmarked content") && !notice.contains("no page with tags"), "the form left untouched is reported: {notice}");
}
