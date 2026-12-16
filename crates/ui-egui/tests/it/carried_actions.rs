//! The app says which scripts and launch actions inserted or combined pages brought along (#9785),
//! even when another notice of the same edit comes first.

use craft::ui::runtime::{env::WindowKey, toast};
use egui_kittest::Harness;
use pdfcraft_ui_egui::{FilePurpose, PdfCraftApp};

/// A PDF of `objs`, numbered from 1, with object 1 its catalog.
fn pdf(objs: &[&str]) -> Vec<u8> {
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

fn plain() -> Vec<u8> {
    pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] >>",
    ])
}

/// One page with a comment whose appearance PdfCraft drew with `?` for a character its fonts
/// lack (its undrawn mark), and which runs a script when the page shows.
fn scripted_and_undrawn() -> Vec<u8> {
    pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Annots [4 0 R] >>",
        "<< /Type /Annot /Subtype /FreeText /Rect [10 10 150 40] /Contents (?) /DA (/Helv 12 Tf 0 g) /PCUndrawn (\\376\\377\\000\\351) /AA << /PV << /S /JavaScript /JS (1;) >> >> >>",
    ])
}

fn harness() -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::inline_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "doc.pdf", None, plain()).expect("fixture opens");
        app
    });
    h.run_steps(4);
    h
}

/// The text of every notice card the main window shows, oldest first.
fn notices(h: &Harness<'static, PdfCraftApp>) -> Vec<String> {
    toast::cards(&h.ctx, &WindowKey::main())
        .into_iter()
        .map(|card| {
            let toast = &card.toast;
            let parts = toast.title.iter().chain(std::iter::once(&toast.message)).chain(&toast.lines);
            parts.map(|part| part.as_str()).filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n")
        })
        .collect()
}

/// An insert whose pages bring both a comment drawn without a character and a script says both:
/// the undrawn-text notice comes first, and the script is still told.
#[test]
fn an_insert_tells_of_its_scripts_when_another_notice_comes_first() {
    let mut h = harness();
    let ctx = h.ctx.clone();
    h.state_mut().use_files(&ctx, FilePurpose::InsertPages, vec![("scripted.pdf".into(), scripted_and_undrawn())]);
    h.run_steps(4);
    let doc = h.state().views[0].id;
    let edit_notices = h.state().session.get(doc).unwrap().edit_notices.clone();
    assert!(edit_notices.len() >= 2, "the fixture brings another notice besides the scripts: {edit_notices:?}");
    let shown = notices(&h);
    assert!(shown.iter().any(|n| n.contains("JavaScript 1")), "the script is told: {shown:?}");
}

/// Create ▸ Multiple files tells of the scripts the files' pages brought, as Combine does.
#[test]
fn creating_a_pdf_from_several_files_tells_of_their_scripts() {
    let mut h = harness();
    let ctx = h.ctx.clone();
    let files = vec![("plain.pdf".into(), plain()), ("scripted.pdf".into(), scripted_and_undrawn())];
    h.state_mut().use_files(&ctx, FilePurpose::CreateMultiple, files);
    h.run_steps(4);
    let shown = notices(&h);
    assert!(shown.iter().any(|n| n.contains("JavaScript 1")), "the script is told: {shown:?}");
}

/// Inserting two files at once whose pages bring a script each tells of both scripts, not of one.
#[test]
fn an_insert_of_several_files_tells_of_all_their_scripts() {
    let mut h = harness();
    let ctx = h.ctx.clone();
    let scripted = || {
        pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /AA << /O << /S /JavaScript /JS (1;) >> >> >>",
        ])
    };
    let files = vec![("one.pdf".into(), scripted()), ("two.pdf".into(), scripted())];
    h.state_mut().use_files(&ctx, FilePurpose::InsertPages, files);
    h.run_steps(4);
    let shown = notices(&h);
    assert!(shown.iter().any(|n| n.contains("JavaScript 2")), "both scripts are told: {shown:?}");
}
