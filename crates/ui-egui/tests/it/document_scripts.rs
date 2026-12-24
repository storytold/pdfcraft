//! The app says that document JavaScripts came along with inserted and combined files (#8731).

use craft::ui::runtime::{env::WindowKey, toast};
use egui_kittest::Harness;
use pdfcraft_ui_egui::{FilePurpose, PdfCraftApp};

/// One page with `annot` on it, and `names` in the catalog's `/Names`.
fn pdf(names: &str, annot: &str) -> Vec<u8> {
    let objs = [
        format!("<< /Type /Catalog /Pages 2 0 R /Names << {names} >> >>"),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".into(),
        format!("<< /Type /Page /Parent 2 0 R /Annots [{annot}] >>"),
    ];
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
    out
}

/// A page with a comment drawn with `?` for a character no font has, which an insert has a
/// notice of its own for, and a document-level script.
fn scripted() -> Vec<u8> {
    pdf(
        "/JavaScript << /Names [(init) << /S /JavaScript /JS (var ready = 1;) >>] >>",
        "<< /Type /Annot /Subtype /FreeText /Rect [10 10 150 40] /Contents (?) /DA (/Helv 12 Tf 0 g) /PCUndrawn (\\376\\377\\000\\351) >>",
    )
}

fn harness() -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::inline_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "doc.pdf", None, pdf("", "")).expect("fixture opens");
        app
    });
    h.run_steps(4);
    h
}

/// The notices the main window shows that speak of document JavaScripts.
fn script_notices(h: &Harness<'static, PdfCraftApp>) -> Vec<String> {
    let cards = toast::cards(&h.ctx, &WindowKey::main());
    cards.iter().map(|card| card.toast.message.as_str().to_string()).filter(|text| text.contains("document JavaScript")).collect()
}

/// Each inserted file that brings scripts is named, whatever else its insert has to say.
#[test]
fn inserting_files_names_those_that_brought_document_scripts() {
    let mut h = harness();
    let ctx = h.ctx.clone();
    let files = vec![("one.pdf".into(), scripted()), ("plain.pdf".into(), pdf("", "")), ("two.pdf".into(), scripted())];
    h.state_mut().use_files(&ctx, FilePurpose::InsertPages, files);
    let doc = h.state().views[0].id;
    let said = h.state().session.get(doc).unwrap().edit_notices.len();
    assert!(said >= 2, "the fixture has another notice besides the scripts");
    h.run_steps(4);
    let shown = script_notices(&h);
    assert_eq!(shown.len(), 2, "{shown:?}");
    assert!(shown.iter().any(|n| n.contains("one.pdf")) && shown.iter().any(|n| n.contains("two.pdf")), "{shown:?}");
}

#[test]
fn creating_a_pdf_from_several_files_tells_of_their_document_scripts() {
    let mut h = harness();
    let ctx = h.ctx.clone();
    h.state_mut().use_files(&ctx, FilePurpose::CreateMultiple, vec![("a.pdf".into(), pdf("", "")), ("b.pdf".into(), scripted())]);
    h.run_steps(4);
    let shown = script_notices(&h);
    assert_eq!(shown.len(), 1, "{shown:?}");
}

#[test]
fn combining_files_tells_of_their_document_scripts() {
    let mut h = harness();
    let ctx = h.ctx.clone();
    h.state_mut().use_files(&ctx, FilePurpose::Combine, vec![("a.pdf".into(), pdf("", "")), ("b.pdf".into(), scripted())]);
    h.run_steps(4);
    h.state_mut().combine_staged(&ctx);
    h.run_steps(4);
    let shown = script_notices(&h);
    assert_eq!(shown.len(), 1, "{shown:?}");
}
