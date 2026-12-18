//! Remove Signature in the app: the Signatures panel's button opens the dialog, which warns and
//! saves a new file; the original is never written over, and a failed save leaves the document
//! as it was. Synthetic document, test digital ID (`crates/sign/tests/data`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft::host::{Picked, ScriptedFiles};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::{PdfCraftApp, SignStep};

use crate::support;

const FIXTURE: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >> endobj
4 0 obj << /Length 45 >> stream
BT /F1 14 Tf 20 150 Td (Please sign below) Tj ET
endstream endobj
5 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> endobj
trailer << /Root 1 0 R >>
%%EOF";

/// A new folder on disk for this test. Signing writes the signed file there itself; what Remove
/// Signature saves goes through the scripted file service, so it is read back from that.
fn dir() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("pdfcraft-remove-signature-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The signed original, as signing left it on disk.
fn original(dir: &Path) -> Vec<u8> {
    std::fs::read(dir.join("signed.pdf")).expect("the signed file is on disk")
}

/// A destination whose write always fails, as a folder that doesn't exist would.
fn unwritable(dir: &Path) -> PathBuf {
    dir.join("missing-folder").join("out.pdf")
}

/// The app on a scripted file service, with the fixture open as `name`.
fn app(files: Arc<ScriptedFiles>, name: &'static str) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        support::install_runtime(&cc.egui_ctx);
        let ctx = egui::Context::default();
        let mut app = crate::control::app_with_files(files);
        app.set_option(&ctx, "language", "en").unwrap();
        app.open_bytes(&ctx, name, None, FIXTURE.to_vec()).expect("opens");
        app.set_option(&ctx, "left", "closed").unwrap();
        app
    });
    h.run_steps(6);
    h
}

/// The app with the fixture signed and saved as `signed.pdf` in `dir`, and its file service.
fn signed(dir: &Path) -> (Harness<'static, PdfCraftApp>, Arc<ScriptedFiles>) {
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![dir.join("signed.pdf")])]).failing_writes(unwritable(dir)));
    let mut h = app(files.clone(), "contract.pdf");
    let p12 = concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12");
    let id = pdfcraft_engine::sign::pkcs12::open(&std::fs::read(p12).unwrap(), "test").unwrap();
    let entry = h.state_mut().add_digital_id(p12, &id.certificate);
    let ctx = h.ctx.clone();
    h.state_mut().start_signing(&ctx, 0, Some([20.0, 20.0, 180.0, 60.0]), None, None);
    {
        let d = h.state_mut().sign_draft.as_mut().unwrap();
        d.selected = Some(entry);
        d.step = SignStep::SignAs;
        d.password = "test".into();
    }
    h.run_steps(2);
    support::outside_menus(&h, "Sign").click();
    h.run_steps(6);
    assert!(h.state().session.get(h.state().views[0].id).unwrap().is_signed(), "the fixture is signed");
    assert!(dir.join("signed.pdf").exists(), "the signed file is written");
    (h, files)
}

fn open_dialog_from_the_panel(h: &mut Harness<'static, PdfCraftApp>) {
    // Open the signature row: a click picks it, Right opens a tree row.
    h.query_all_by(|n| n.role() == egui::accesskit::Role::TreeItem && n.label().is_some_and(|l| l.contains("Signed by")))
        .next()
        .expect("the signature's row")
        .click();
    h.run_steps(1);
    h.key_press(egui::Key::ArrowRight);
    h.run_steps(2);
    h.get_by_label("Remove signature…").click();
    h.run_steps(3);
    assert!(h.state().remove_sig.is_some(), "Remove Signature is open");
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Remove Signature");
}

/// The text of every notice card the main window shows, oldest first, joined.
fn notices(h: &Harness<'static, PdfCraftApp>) -> String {
    use craft::ui::runtime::{env::WindowKey, toast};
    toast::cards(&h.ctx, &WindowKey::main())
        .into_iter()
        .map(|card| {
            let toast = &card.toast;
            let parts = toast.title.iter().chain(std::iter::once(&toast.message)).chain(&toast.lines);
            parts.map(|part| part.as_str()).filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n")
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Choose Remove and Save As… with the save picker answering `dest`.
fn remove_and_save_as(h: &mut Harness<'static, PdfCraftApp>, files: &ScriptedFiles, dest: &Path) {
    files.queue(Picked::Paths(vec![dest.to_path_buf()]));
    h.get_by_label("Remove and Save As…").click();
    h.run_steps(6);
}

#[test]
fn the_panel_removes_a_signature_into_a_new_file_and_keeps_the_original() {
    let dir = dir();
    let (mut h, files) = signed(&dir);
    let original = original(&dir);
    open_dialog_from_the_panel(&mut h);
    // The warning and the choice are shown before anything changes.
    h.get_by_label_contains("invalidates this signature in the version that results");
    h.get_by_label("Keep an empty signature field to sign again");
    assert!(!h.state().session.get(h.state().views[0].id).unwrap().dirty, "nothing changed yet");

    let dest = dir.join("signed_unsigned.pdf");
    remove_and_save_as(&mut h, &files, &dest);

    assert_eq!(std::fs::read(dir.join("signed.pdf")).unwrap(), original, "the original is untouched");
    let new = files.file(&dest).expect("the new version is written");
    assert!(!new.windows(10).any(|w| w == b"/ByteRange"), "the only signature is gone from the new file, history included");
    let s = h.state();
    let doc = s.session.get(s.views[0].id).unwrap();
    assert!(doc.signatures.is_empty() && !doc.dirty);
    assert_eq!(doc.path.as_deref(), Some(dest.to_string_lossy().as_ref()), "the document now is the new file, ready to edit and sign");
    let msg = notices(&h);
    assert!(msg.contains("Removed the signature") && msg.contains("signed_unsigned.pdf") && msg.contains("checked to reopen"), "{msg}");
}

#[test]
fn the_original_file_is_never_the_destination() {
    let dir = dir();
    let (mut h, files) = signed(&dir);
    let original = original(&dir);
    open_dialog_from_the_panel(&mut h);
    remove_and_save_as(&mut h, &files, &dir.join("signed.pdf"));
    assert!(notices(&h).contains("Choose another file"), "{}", notices(&h));
    assert!(files.written().is_empty(), "nothing was saved");
    assert_eq!(std::fs::read(dir.join("signed.pdf")).unwrap(), original);
    let s = h.state();
    let doc = s.session.get(s.views[0].id).unwrap();
    assert!(doc.is_signed() && !doc.dirty, "nothing was removed");
}

// Case 8 — the new file can't be written: the original stays, nothing is written, and the
// removal is undone so the document is as it was.
#[test]
fn a_failed_save_undoes_the_removal_and_leaves_no_file() {
    let dir = dir();
    let (mut h, files) = signed(&dir);
    let original = original(&dir);
    open_dialog_from_the_panel(&mut h);
    let dest = unwritable(&dir);
    remove_and_save_as(&mut h, &files, &dest);
    assert!(notices(&h).contains("Couldn't save"), "{}", notices(&h));
    assert!(files.file(&dest).is_none());
    assert!(files.written().is_empty(), "nothing was saved");
    assert_eq!(std::fs::read(dir.join("signed.pdf")).unwrap(), original);
    let s = h.state();
    let doc = s.session.get(s.views[0].id).unwrap();
    assert!(doc.is_signed() && !doc.dirty, "the removal was undone");
}

#[test]
fn a_document_without_signatures_says_so_and_explains_page_content() {
    let mut h = app(Arc::new(ScriptedFiles::new()), "plain.pdf");
    let ctx = h.ctx.clone();
    h.state_mut().run_command(&ctx, "sign.remove");
    h.run_steps(3);
    h.get_by_label("This document has no signature that can be removed.");
    h.get_by_label_contains("is not a field or an annotation");
    // The footer's Close, not the title bar's.
    h.query_all_by_label("Close").last().unwrap().click();
    h.run_steps(2);
    assert!(h.state().remove_sig.is_none());
}

// With "flatten Fill & Sign marks when saving" on, the save adds an edit of its own after the
// removal; a failed save must undo both, not just that one.
#[test]
fn a_failed_save_undoes_the_removal_even_after_flattening_marks() {
    let dir = dir();
    let (mut h, files) = signed(&dir);
    let id = h.state().views[0].id;
    let typed = pdfcraft_engine::Shape::TypedSignature { rect: [200.0, 20.0, 280.0, 50.0], contours: vec![vec![[0.1, 0.2], [0.5, 0.9], [0.9, 0.2]]] };
    let style = pdfcraft_engine::Style::default_for(&typed);
    let mark = pdfcraft_engine::NewAnnotation { page: 0, shape: typed, style, contents: String::new(), author: "Ada".into() };
    h.state_mut().session.apply(id, pdfcraft_engine::Edit::AddAnnotation(mark)).unwrap();
    let before = h.state().session.get(id).unwrap().can_undo().map(str::to_owned);
    h.state_mut().flatten_fill_sign_on_save = true;
    h.run_steps(2);
    // The digital signature, not the visual one.
    h.state_mut().start_remove_signature(None);
    h.run_steps(2);
    assert!(h.state().remove_sig.as_ref().unwrap().items[0].field.is_some());
    let dest = unwritable(&dir);
    remove_and_save_as(&mut h, &files, &dest);
    assert!(files.file(&dest).is_none());
    let s = h.state();
    let doc = s.session.get(id).unwrap();
    assert!(doc.is_signed(), "the removal was undone, not only the flattening");
    assert_eq!(doc.can_undo().map(str::to_owned), before, "back to the state before the removal");
}

// From the panel row of a signature that can't be removed, the dialog shows why and asks for
// one that can, instead of saying none can.
#[test]
fn a_blocked_signature_asked_for_from_the_panel_asks_for_another() {
    let dir = dir();
    let (mut h, _files) = signed(&dir);
    let id = h.state().views[0].id;
    let field = h.state().session.get(id).unwrap().signatures[0].field.clone();
    // Block it by hand, as a certification by another signature would.
    h.state_mut().start_remove_signature(Some(&field));
    {
        let d = h.state_mut().remove_sig.as_mut().unwrap();
        d.items.push(d.items[0].clone());
        d.items[0].blocked = Some(pdfcraft_engine::clear_signature::Blocker::LockedBy("Other".into()));
        d.selected = Some(0);
    }
    h.run_steps(3);
    h.get_by_label("Choose a signature that can be removed.");
    h.get_by_label("Cancel").click();
    h.run_steps(2);
    assert!(h.state().remove_sig.is_none());
}
