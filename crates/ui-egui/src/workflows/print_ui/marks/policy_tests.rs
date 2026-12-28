//! A print refused after the document's Will Print action has run says so, and what the action changed stays.

use std::sync::Arc;

use craft::host::{AppInfo, Host, ManualJobs, ScriptedFiles};

use crate::PdfCraftApp;

/// A form whose Will Print action writes "ran" in its `log` field, on the largest page a PDF can have.
const HUGE_WITH_ACTION: &[u8] = b"%PDF-1.7\n\
    1 0 obj << /Type /Catalog /Pages 2 0 R /AA << /WP 6 0 R >> /AcroForm << /Fields [4 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 5 0 R >> >> >> >> endobj\n\
    2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
    3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 14400 14400] /Annots [4 0 R] >> endobj\n\
    4 0 obj << /Type /Annot /Subtype /Widget /FT /Tx /T (log) /V () /Rect [20 250 180 270] /P 3 0 R /F 4 >> endobj\n\
    5 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >> endobj\n\
    6 0 obj << /S /JavaScript /JS (getField\\('log'\\).value = 'ran';) >> endobj\n\
    trailer << /Root 1 0 R /Size 7 >>\n";

fn app() -> (PdfCraftApp, crate::DocId) {
    let host = Host::builder(AppInfo { id: "pdfcraft", name: "PdfCraft", version: "0" })
        .files(Arc::new(ScriptedFiles::answering([])))
        .jobs(Arc::new(ManualJobs::new()))
        .build();
    let mut app = PdfCraftApp::for_unit_tests_on(Arc::new(host));
    let ctx = egui::Context::default();
    app.set_option(&ctx, "language", "en").unwrap();
    app.open_bytes(&ctx, "action.pdf", None, HUGE_WITH_ACTION.to_vec()).unwrap();
    app.print_draft.marks.on = true;
    let id = app.active_ids().map(|(_, id)| id).unwrap();
    (app, id)
}

fn log(app: &PdfCraftApp, id: crate::DocId) -> String {
    app.session.get(id).unwrap().form.iter().find(|f| f.name == "log").map(|f| f.value.join(",")).unwrap_or_default()
}

/// The refusal that comes after the action (a late misfit, which the check before it would have caught
/// had the action's change been known) names the action, and the field it set stays set.
#[test]
fn a_refusal_after_the_will_print_action_says_it_ran_and_its_change_stays() {
    let (mut app, id) = app();
    assert!(app.run_will_print(&egui::Context::default(), id), "the action ran");
    assert_eq!(log(&app, id), "ran");
    let said = app.print_after_action(id, true).expect_err("the marks don't fit");
    assert!(said.contains("print action has already run"), "{said}");
    assert_eq!(log(&app, id), "ran", "the action's change stays");
}

/// With no action run, a refusal names none.
#[test]
fn a_refusal_with_no_action_run_names_no_action() {
    let (mut app, id) = app();
    let said = app.print_after_action(id, false).expect_err("the marks don't fit");
    assert!(!said.contains("print action"), "{said}");
}
