//! Use a certificate in the real shell: draw a signature, create a digital ID, sign, validate.

use crate::support;
use crate::support::AppHarness as _;
use std::sync::Arc;

use craft::host::{Picked, ScriptedFiles};
use egui::{Pos2, pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use pdfcraft_engine::SignatureStatus;
use pdfcraft_ui_egui::{PdfCraftApp, QuickTool, RightPanel, SignStep};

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

/// [`FIXTURE`] with a text field to fill in, clear of where the tests sign: an ordinary
/// interactive form.
const FORM_FIXTURE: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [6 0 R] >> >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [6 0 R] >> endobj
4 0 obj << /Length 45 >> stream
BT /F1 14 Tf 20 150 Td (Please sign below) Tj ET
endstream endobj
5 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> endobj
6 0 obj << /Type /Annot /Subtype /Widget /FT /Tx /T (Company) /Rect [230 5 290 25] /P 3 0 R /F 4 >> endobj
trailer << /Root 1 0 R >>
%%EOF";

/// A fresh folder per call: tests run in parallel and must not remove each other's files.
fn dir() -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("pdfcraft-signing-ui-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn harness(dir: std::path::PathBuf) -> Harness<'static, PdfCraftApp> {
    harness_with(dir, FIXTURE)
}

fn harness_with(dir: std::path::PathBuf, pdf: &'static [u8]) -> Harness<'static, PdfCraftApp> {
    // Each signing asks where to save once: the file picker answers `contract_signed.pdf` in `dir`.
    let answers = std::iter::repeat_with(|| Picked::Saved { path: dir.join("contract_signed.pdf"), file_type: None }).take(8);
    let files = Arc::new(ScriptedFiles::answering(answers));
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::app_with_files(files);
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "contract.pdf", None, pdf.to_vec()).expect("opens");
            app.set_option(&egui::Context::default(), "left", "closed").unwrap();
            app
        }
    });
    h.run_steps(6);
    h
}

fn at(h: &Harness<'static, PdfCraftApp>, x: f32, y: f32) -> Pos2 {
    let r = h.state().views[0].page_screen_rect(0).expect("page 1 on screen");
    pos2(r.left() + x / 300.0 * r.width(), r.top() + (200.0 - y) / 200.0 * r.height())
}

fn drag(h: &mut Harness<'static, PdfCraftApp>, from: Pos2, to: Pos2) {
    h.hover_at(from);
    h.run_steps(1);
    h.drag_at(from);
    h.run_steps(1);
    for k in 1..=4 {
        h.hover_at(from + (to - from) * (k as f32 / 4.0));
        h.run_steps(1);
    }
    h.drop_at(to);
    h.run_steps(3);
}

fn field<'a>(h: &'a Harness<'static, PdfCraftApp>, label: &'a str) -> egui_kittest::Node<'a> {
    h.get_all_by_label(label).last().unwrap_or_else(|| panic!("no {label:?}"))
}

#[test]
fn ctrl_alt_q_types_an_email_without_quitting() {
    let mut h = harness(dir());
    // States the default explicitly: Linux binds Ctrl+Q to Quit, so the key must be kept from it (Windows binds nothing, #9227).
    h.ctx.set_os(egui::os::OperatingSystem::Nix);
    h.execute("sign.digital");
    let (a, b) = (at(&h, 40.0, 90.0), at(&h, 220.0, 40.0));
    drag(&mut h, a, b);
    assert_eq!(h.state().sign_draft.as_ref().unwrap().step, SignStep::Configure);
    field(&h, "Email Address").click();
    h.run_steps(1);
    field(&h, "Email Address").type_text("test");
    h.run_steps(1);
    // The key and text events produced by Ctrl+Alt+Q on German QWERTZ.
    h.input_mut().events.push(egui::Event::Key {
        key: egui::Key::Q,
        physical_key: Some(egui::Key::Q),
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers { ctrl: true, command: true, alt: true, ..Default::default() },
    });
    h.input_mut().events.push(egui::Event::Text("@".into()));
    h.step();
    assert!(!h.output().viewport_output.values().any(|v| v.commands.contains(&egui::ViewportCommand::Close)));
    assert_eq!(h.state().sign_draft.as_ref().unwrap().new_id.email, "test@");
    field(&h, "Email Address").type_text("example.org");
    h.run_steps(1);
    assert_eq!(h.state().sign_draft.as_ref().unwrap().new_id.email, "test@example.org");
    assert!(h.state().sign_draft.is_some());
}

#[test]
fn drawing_a_signature_creating_an_id_signing_and_trusting() {
    let dir = dir();
    let mut h = harness(dir.clone());
    create_signing_id(&mut h);
    sign_with_created_id(&mut h, &dir);
    trust_signer_and_inspect_certificate(&mut h);
    verify_signed_snapshot_reuse(&mut h);
    verify_dirty_snapshot_close(&mut h);
    assert_trust_and_id_persist(&h);
}

fn create_signing_id(h: &mut Harness<'static, PdfCraftApp>) {
    assert!(h.execute("sign.digital"));
    assert_eq!(h.state().quick_tool, QuickTool::SignArea { certify: false });
    let (a, b) = (at(h, 40.0, 90.0), at(h, 220.0, 40.0));
    drag(h, a, b);
    assert!(h.state().sign_draft.is_some());
    assert_eq!(h.state().sign_draft.as_ref().map(|d| d.step), Some(SignStep::Configure), "no IDs yet: configure one");

    // Create a new digital ID (P-256 keeps the test fast).
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Configure a Digital ID for Signing");
    field(h, "Name").click();
    h.run_steps(1);
    field(h, "Name").type_text("Grace Hopper");
    h.state_mut().sign_draft.as_mut().unwrap().new_id.key = 3;
    for (label, text) in [("Password", "secret12"), ("Confirm Password", "secret12")] {
        field(h, label).click();
        h.run_steps(1);
        field(h, label).type_text(text);
        h.run_steps(1);
    }
    // The toolbar has a Save too: the dialog's is the one.
    h.get_all_by_role(egui::accesskit::Role::Dialog).last().expect("the dialog").get_by_label("Save").click();
    h.run_steps(3);
    assert_eq!(h.state().digital_ids.len(), 1);
    assert!(std::path::Path::new(&h.state().digital_ids[0].path).exists(), "saved as a .p12");
    h.get_by_label("Grace Hopper");
    h.get_by_label("Continue").click();
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::Heading, "Sign as \"Grace Hopper\"");
}

fn sign_with_created_id(h: &mut Harness<'static, PdfCraftApp>, dir: &std::path::Path) {
    // A wrong password says so.
    field(h, "Digital ID password").click();
    h.run_steps(1);
    field(h, "Digital ID password").type_text("nope");
    support::outside_menus(h, "Sign").click();
    h.run_steps(3);
    h.get_by_label("The password is incorrect.");
    h.state_mut().sign_draft.as_mut().unwrap().password = "secret12".into();
    field(h, "Reason").click();
    h.run_steps(1);
    field(h, "Reason").type_text("I approve");
    support::outside_menus(h, "Sign").click();
    h.run_steps(6);

    let s = h.state();
    assert!(s.dialogs.open_dialogs().is_empty());
    assert!(dir.join("contract_signed.pdf").exists());
    let doc = s.session.get(s.views[0].id);
    assert!(doc.is_some(), "signed document remains open");
    if let Some(doc) = doc {
        assert_eq!(doc.name, "contract_signed.pdf");
        let signature = doc.signatures.iter().find(|signature| signature.signed);
        assert!(signature.is_some(), "the saved document contains a signature");
        if let Some(signature) = signature {
            assert_eq!((signature.status, signature.reason.as_deref(), signature.page), (SignatureStatus::Unknown, Some("I approve"), Some(0)));
        }
    }
    assert_eq!(crate::ui::right(s), Some(RightPanel::Signatures));
    h.get_by_label("At least one signature has problems.");
}

fn trust_signer_and_inspect_certificate(h: &mut Harness<'static, PdfCraftApp>) {
    // Signatures panel: expand, trust the signer → valid. The head row is the panel list's item.
    {
        use egui::accesskit::Role;
        let roles: Vec<Role> = h.query_all_by_label_contains("Signed by Grace Hopper").map(|n| n.accesskit_node().role()).collect();
        h.query_all_by_label_contains("Signed by Grace Hopper")
            .find(|n| matches!(n.accesskit_node().role(), Role::ListItem | Role::TreeItem | Role::Row))
            .unwrap_or_else(|| panic!("the signature's row in the Signatures panel, among {roles:?}"))
            .click();
    }
    h.run_steps(2);
    h.get_by_label("Signature validity is UNKNOWN:");
    // An unknown signer can be inspected before deciding whether to trust it.
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Show certificate…").click();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Certificate Viewer");
    h.get_by_label("OK").click();
    h.run_steps(2);
    // Seed a find so the trust path proves it invalidates the view: trust rebuilds
    // the display copy, and the next frame must draw from it without any zoom change.
    let mut find = pdfcraft_ui_egui::canvas::Find::default();
    find.matches.set_page(0, std::iter::once(0..5).collect::<Vec<_>>());
    h.state_mut().views[0].find = Some(find);
    h.get_by_label("Add to trusted certificates").click();
    h.run_steps(3);
    h.get_by_label("Signed and all signatures are valid.");
    let s = h.state();
    let doc = s.session.get(s.views[0].id);
    assert!(doc.is_some(), "the original signed document remains open");
    if let Some(doc) = doc {
        assert_eq!(doc.signatures[0].status, SignatureStatus::Valid);
        assert!(!doc.dirty, "trust alone is not an edit");
    }
    assert!(s.views[0].find.as_ref().is_some_and(|f| f.matches.is_empty()), "trust invalidates the view without zooming");
    // Show certificate: the Certificate Viewer.
    h.get_by_label("Show certificate…").click();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Certificate Viewer");
    assert!(h.get_all_by_label_contains("CN=Grace Hopper").count() >= 2, "issued to and by (self-signed)");
    h.run_steps(2);
    h.get_by_label("Details").click();
    h.run_steps(2);
    // The row and its label both carry the name.
    assert!(h.query_all_by_label("SHA-256 digest").next().is_some(), "the digest row shows");
    h.run_steps(2);
    h.get_by_label("Trust").click();
    h.run_steps(2);

    h.get_by_label("This certificate is in your list of trusted certificates.");
    h.run_steps(2);
    h.get_by_label("OK").click();
    h.run_steps(2);
    assert!(h.state().dialogs.open_dialogs().is_empty());
    assert!(h.state().cert_viewer.is_none(), "OK dismisses the viewer");
    // Show certificate opens the viewer every time, not only the first (#9187).
    for _ in 0..2 {
        h.get_by_label("Show certificate…").click();
        h.run_steps(3);
        assert!(h.state().cert_viewer.is_some());
        h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Certificate Viewer");
        h.get_by_label("OK").click();
        h.run_steps(2);
        assert!(h.state().cert_viewer.is_none());
    }
}

fn verify_signed_snapshot_reuse(h: &mut Harness<'static, PdfCraftApp>) {
    // View signed version opens the bytes the signature covers as a new document.
    h.get_by_label("View signed version").click();
    h.run_steps(3);
    let s = h.state();
    assert_eq!(s.views.len(), 2);
    let signed_version = s.session.get(s.views[1].id);
    assert!(signed_version.is_some(), "the signed version opens in its own tab");
    if let Some(version) = signed_version {
        assert!(version.name.contains("signed version") && version.signatures.iter().any(|signature| signature.signed));
    }
    assert!(s.views[0].snapshot.is_none());
    assert!(s.views[1].snapshot.as_ref().is_some_and(|snap| snap.kind == pdfcraft_ui_egui::canvas::SnapshotKind::SignedVersion));
    // A repeat click reuses the snapshot tab instead of opening another identical one.
    h.get_by_label("View signed version").click();
    h.run_steps(3);
    let s = h.state();
    assert_eq!((s.views.len(), s.active), (2, Some(1)));
    // A repeat from the original tab reuses it too.
    h.state_mut().active = Some(0);
    h.run_steps(1);
    h.get_by_label("View signed version").click();
    h.run_steps(3);
    let s = h.state();
    assert_eq!((s.views.len(), s.active), (2, Some(1)));
    // The snapshot tab says what it is.
    h.get_by_label_contains("You are viewing the signed version of");
    // Closing a clean snapshot closes the tab with no save prompt. The bar's own
    // Close is addressed from its message, because the tab chrome has a Close button
    // with the same label.
    let label = h.get_by_label_contains("You are viewing the signed version of");
    let label_row = label.rect().y_range();
    let mut node = label;
    let mut close = None;
    for _ in 0..4 {
        if let Some(pill) = node.query_by_label("Close") {
            close = Some(pill);
            break;
        }
        let Some(up) = node.parent() else { break };
        node = up;
    }
    assert!(close.is_some(), "the notice bar holds its own Close");
    // The bar's Close sits in the bar's row and the tab chrome's sits above it. Without
    // this the walk could reach the chrome's button, which closes the same tab, and the
    // test would pass with the bar's own button never pressed.
    if let Some(close) = close {
        assert!(label_row.contains(close.rect().center().y), "the Close found is the bar's own");
        close.click();
        h.run_steps(2);
        assert_eq!(h.state().views.len(), 1);
        assert!(h.query_by_label_contains("before closing?").is_none(), "a clean snapshot closes with no save prompt");
    }
}

fn verify_dirty_snapshot_close(h: &mut Harness<'static, PdfCraftApp>) {
    // Closing a dirty snapshot asks about saving instead of closing at once.
    h.get_by_label("View signed version").click();
    h.run_steps(3);
    let id = h.state().views[1].id;
    h.state_mut().session.apply(id, pdfcraft_engine::Edit::SetInfo { key: "Title".into(), value: "Dirty".into() }).unwrap();
    h.state_mut().views[1].close_requested = true;
    h.run_steps(2);
    assert_eq!(h.state().views.len(), 2);
    assert!(h.query_all_by_label("Save changes to “contract_signed (signed version).pdf” before closing?").next().is_some());
    let discard = "Don't Save";
    h.query_all_by_label(discard).last().expect("the question has a Don't Save / No button").click();
    h.run_steps(2);
    assert_eq!(h.state().views.len(), 1);
}

fn assert_trust_and_id_persist(h: &Harness<'static, PdfCraftApp>) {
    // Trusted certificates and the ID list persist.
    let saved = h.state().settings_snapshot();
    let mut fresh = crate::control::new_app();
    fresh.set_option(&egui::Context::default(), "language", "en").unwrap();
    fresh.apply_settings(&saved);
    assert_eq!((fresh.digital_ids.len(), fresh.session.trusted_certificates().len()), (1, 1));
}

#[test]
fn certifying_without_a_visible_signature() {
    let dir = dir().join("certify");
    std::fs::create_dir_all(&dir).unwrap();
    let mut h = harness(dir.clone());
    // An ID from a file.
    let p12 = concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12");
    assert!(h.execute("sign.certify_invisible"));
    h.run_steps(2);
    {
        let d = h.state_mut().sign_draft.as_mut().unwrap();
        assert_eq!((d.rect, d.certify), (None, Some(2)));
        d.new_id.create = false;
        d.new_id.file = p12.into();
        d.new_id.file_password = "test".into();
    }
    h.run_steps(1);
    h.get_by_label("Continue").click();
    h.run_steps(2);
    assert_eq!(h.state().digital_ids.len(), 1);
    // The dialog shrinks onto this step. egui centers an area from the previous frame's size,
    // so give the buttons a frame to land before clicking.
    h.run_steps(2);
    h.get_by_label("Continue").click();
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Certify as \"Test Signer EC\"");
    h.get_by_label("Permitted actions after certifying");
    h.state_mut().sign_draft.as_mut().unwrap().password = "test".into();
    support::outside_menus(&h, "Sign").click();
    h.run_steps(6);
    let s = h.state();
    assert_eq!(s.sign_draft.as_ref().and_then(|d| d.error.clone()), None);
    let doc = s.session.get(s.views[0].id).unwrap();
    let sig = doc.signatures.iter().find(|x| x.signed).unwrap();
    assert_eq!((sig.certify, sig.visible), (Some(2), false));
    h.get_all_by_label_contains("Certified by Test Signer EC").next().expect("the certification is shown");
}

#[test]
fn save_as_keeps_a_signed_document_incremental() {
    // #2165: Save As to a new file rewrites unsigned documents in full; a signed one is appended
    // to, or its signature would no longer cover the file.
    let p12 = concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12");
    let digital_id = pdfcraft_engine::sign::pkcs12::open(&std::fs::read(p12).unwrap(), "test").unwrap();
    let mut s = pdfcraft_engine::Session::new();
    let id = s.open("contract.pdf", None, std::sync::Arc::new(FIXTURE.to_vec()), None).unwrap();
    let opts = pdfcraft_engine::SignOptions { page: 0, rect: Some([20.0, 20.0, 180.0, 60.0]), ..Default::default() };
    let signed = s.sign(id, &digital_id, opts).unwrap();
    let out = dir().join("copy.pdf");
    let (bytes, cert) = (signed.to_vec(), digital_id.certificate.clone());
    let files = Arc::new(ScriptedFiles::answering([Picked::Saved { path: out.clone(), file_type: None }]));
    let app_files = files.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::app_with_files(app_files);
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "contract.pdf", None, bytes).expect("opens");
            app.session.set_trusted_certificates(vec![cert]);
            app
        }
    });
    h.run_steps(4);
    let status = |h: &Harness<'static, PdfCraftApp>| {
        let s = h.state();
        s.session.get(s.views[0].id).unwrap().signatures.iter().find(|x| x.signed).map(|x| x.status)
    };
    assert_eq!(status(&h), Some(SignatureStatus::Valid));
    let ctx_h = h.ctx.clone();
    // Save As asks where first, and writes once the answer arrives on a later pass.
    h.state_mut().save_active(&ctx_h, pdfcraft_ui_egui::SaveTarget::As);
    h.run_steps(4);
    let saved = files.file(&out).expect("a signed document can be saved as a copy");
    assert!(saved.starts_with(&signed), "the signed revision is kept as it was");
    assert_eq!(status(&h), Some(SignatureStatus::Valid));
}

/// A one-page document whose only signature field is signed but named far past the 4096 bytes the
/// signature field walk reads, with a cross-reference table so it opens as written.
fn signature_past_the_field_walk() -> Vec<u8> {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Annots [4 0 R] >>".into(),
        format!("<< /Type /Annot /Subtype /Widget /FT /Sig /T ({}) /V 5 0 R /Rect [20 20 180 60] /P 3 0 R >>", "a".repeat(64 << 10)),
        "<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /ByteRange [0 1 2 1] /Contents <00> >>".into(),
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

#[test]
fn save_as_appends_to_a_document_whose_field_walk_passes_a_signature_over() {
    // The walk stops short of the signed field, so its signature is not listed; Save As must still
    // treat the document as signed and append to it, or that signature would no longer cover it.
    let bytes = signature_past_the_field_walk();
    let (original, out) = (bytes.clone(), dir().join("copy.pdf"));
    let files = Arc::new(ScriptedFiles::answering([Picked::Saved { path: out.clone(), file_type: None }]));
    let app_files = files.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::app_with_files(app_files);
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "form.pdf", None, bytes).expect("opens");
            app
        }
    });
    h.run_steps(4);
    // An edit to save: an unedited copy is the original's bytes, appended to or not.
    let shape = pdfcraft_engine::Shape::Rectangle { rect: [200.0, 120.0, 260.0, 180.0] };
    let style = pdfcraft_engine::Style::default_for(&shape);
    let note = pdfcraft_engine::NewAnnotation { page: 0, style, shape, contents: "Checked".into(), author: "Tester".into() };
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::AddAnnotation(note)));
    let ctx_h = h.ctx.clone();
    // Save As asks where first, and writes once the answer arrives on a later pass.
    h.state_mut().save_active(&ctx_h, pdfcraft_ui_egui::SaveTarget::As);
    h.run_steps(4);
    let saved = files.file(&out).expect("the document can be saved as a copy");
    assert!(saved.starts_with(&original), "Save As rewrote the file instead of appending to it");
    let mut s = pdfcraft_engine::Session::new();
    let id = s.open("copy.pdf", None, std::sync::Arc::new(saved), None).expect("the copy opens");
    let notes: Vec<_> = s.get(id).unwrap().info.annotations.iter().filter_map(|a| a.contents.as_deref()).collect();
    assert!(notes.contains(&"Checked"), "the copy has the comment added before Save As: {notes:?}");
}

/// The fixture with an empty signature field across the bottom of the page.
const WITH_FIELD: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [6 0 R] >> >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Annots [6 0 R] >> endobj
6 0 obj << /Type /Annot /Subtype /Widget /FT /Sig /T (Approver) /Rect [20 20 280 80] /P 3 0 R /F 4 >> endobj
trailer << /Root 1 0 R >>
%%EOF";

/// Clicking an empty signature field opens Sign for that field, and signing fills it.
#[test]
fn clicking_an_empty_signature_field_signs_it() {
    let dir = dir().join("field");
    std::fs::create_dir_all(&dir).unwrap();
    let mut h = harness(dir.clone());
    sign_the_empty_field(&mut h);
    let s = h.state();
    let sig = s.session.get(s.views[1].id).unwrap().signatures.iter().find(|x| x.field == "Approver").cloned().unwrap();
    assert!(sig.signed && sig.visible);
}

/// The centre of `WITH_FIELD`'s signature field, opened as the second document.
fn field_centre(h: &Harness<'static, PdfCraftApp>) -> Pos2 {
    let r = h.state().views[1].page_screen_rect(0).expect("on screen");
    pos2(r.left() + 150.0 / 300.0 * r.width(), r.top() + (200.0 - 50.0) / 200.0 * r.height())
}

/// Opens `WITH_FIELD` as the second document and signs its empty field with the test ID, by
/// clicking the field.
fn sign_the_empty_field(h: &mut Harness<'static, PdfCraftApp>) {
    let ctx_h = h.ctx.clone();
    h.state_mut().open_bytes(&ctx_h, "form.pdf", None, WITH_FIELD.to_vec()).unwrap();
    h.state_mut().active = Some(1);
    h.run_steps(6);
    let p = field_centre(h);
    h.hover_at(p);
    h.run_steps(1);
    h.drag_at(p);
    h.run_steps(1);
    h.drop_at(p);
    h.run_steps(3);
    assert!(h.state().sign_draft.is_some());
    assert_eq!(h.state().sign_draft.as_ref().and_then(|d| d.field.clone()).as_deref(), Some("Approver"));
    let entry = {
        let id = pdfcraft_engine::sign::pkcs12::open(
            &std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap(),
            "test",
        )
        .unwrap();
        h.state_mut().add_digital_id(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12"), &id.certificate)
    };
    {
        let d = h.state_mut().sign_draft.as_mut().unwrap();
        d.selected = Some(entry);
        d.step = SignStep::SignAs;
        d.password = "test".into();
    }
    h.run_steps(2);
    support::outside_menus(h, "Sign").click();
    h.run_steps(6);
}

/// Whether the page's hover tip shows and says `text`.
fn tip_says(h: &Harness<'static, PdfCraftApp>, text: &str) -> bool {
    let tips: Vec<egui::Rect> = h.query_all_by_role(egui::accesskit::Role::Tooltip).map(|n| n.rect()).collect();
    h.query_all_by_label_contains(text).any(|n| tips.iter().any(|tip| tip.contains(n.rect().center())))
}

/// A signed field's validation badge is the viewer's own mark, not part of the page: its verdict
/// is the tip with any tool, beside that tool's cursor.
#[test]
fn a_signature_badge_says_its_verdict_with_any_tool() {
    let dir = dir().join("badge");
    std::fs::create_dir_all(&dir).unwrap();
    let mut h = harness(dir.clone());
    sign_the_empty_field(&mut h);
    let verdict = {
        let s = h.state();
        let sig = s.session.get(s.views[1].id).unwrap().signatures.iter().find(|x| x.field == "Approver").cloned().unwrap();
        sig.summary()
    };
    let p = field_centre(&h);
    let hover = |h: &mut Harness<'static, PdfCraftApp>, tool: QuickTool, at: Pos2| {
        h.state_mut().quick_tool = tool;
        h.run_steps(4);
        h.hover_at(at);
        h.run_steps(4);
        (h.output().platform_output.cursor_icon, tip_says(h, verdict))
    };
    assert!(hover(&mut h, QuickTool::Select, p).1, "the Select tool shows the verdict");
    let stamp = QuickTool::Stamp(pdfcraft_engine::StampKind::DynApproved);
    assert_eq!(hover(&mut h, stamp, p + egui::vec2(1.0, 0.0)), (egui::CursorIcon::Crosshair, true), "so does a stamp, beside its crosshair");
}

fn open_xfa_signing_form(h: &mut Harness<'static, PdfCraftApp>) {
    let bytes = pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::signing_events_template());
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, "events.pdf", None, bytes).unwrap();
    // Only the visible tab consumes its render results. The hidden contract may still have
    // a pending page, so waiting for every document here can never finish.
    crate::support::wait_until(h, "the XFA page in the active tab", |app| {
        app.active == Some(1) && app.views.get(1).is_some_and(|view| view.page_screen_rect(0).is_some() && !view.render_pending())
    });
}

/// Signing a dynamic form's signature box in the app runs its XFA preSign script as signing begins,
/// so its notice and the value it sets show before the signer confirms, and that value is in the
/// signed file; its postSign script runs once signed, its change left to save.
#[test]
fn signing_an_xfa_box_runs_its_signing_scripts_in_the_app() {
    let dir = dir().join("xfa-events");
    std::fs::create_dir_all(&dir).unwrap();
    let mut h = harness(dir.clone());
    open_xfa_signing_form(&mut h);
    let named = |h: &Harness<'static, PdfCraftApp>, n: &str| {
        let s = h.state();
        s.session.get(s.views[1].id).unwrap().form.iter().find(|f| f.name == n || f.name.ends_with(&format!(".{n}[0]"))).cloned().unwrap()
    };
    let p = {
        let s = h.state();
        let doc = s.session.get(s.views[1].id).unwrap();
        pdfcraft_ui_egui::forms_ui::field_screen_rect(&s.views[1], &doc.info, &named(&h, "sign"), 0).expect("on screen").center()
    };
    h.hover_at(p);
    h.run_steps(1);
    h.drag_at(p);
    h.run_steps(1);
    h.drop_at(p);
    h.run_steps(3);
    assert!(h.state().sign_draft.is_some());
    assert!(h.query_by_label_contains("Signing notice").is_some(), "the preSign script's notice shows before signing");
    assert_eq!(named(&h, "when").value, ["signed"], "and what it set, under the dialog");
    let entry = {
        let id = pdfcraft_engine::sign::pkcs12::open(
            &std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap(),
            "test",
        )
        .unwrap();
        h.state_mut().add_digital_id(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12"), &id.certificate)
    };
    {
        let d = h.state_mut().sign_draft.as_mut().unwrap();
        d.selected = Some(entry);
        d.step = SignStep::SignAs;
        d.password = "test".into();
    }
    h.run_steps(2);
    support::outside_menus(&h, "Sign").click();
    h.run_steps(6);
    // The signed file holds the preSign script's value; the postSign one waits to be saved.
    let signed = std::fs::read(dir.join("contract_signed.pdf")).unwrap();
    let mut s = pdfcraft_engine::Session::new();
    let id = s.open("signed.pdf", None, std::sync::Arc::new(signed), None).unwrap();
    let value =
        |n: &str| s.get(id).unwrap().form.iter().find(|f| f.name == n || f.name.ends_with(&format!(".{n}[0]"))).map(|f| f.value.clone()).unwrap();
    assert_eq!(value("when"), ["signed"]);
    assert!(value("after").is_empty());
    assert_eq!(named(&h, "after").value, ["done"]);
    let st = h.state();
    assert!(st.session.get(st.views[1].id).unwrap().dirty, "the postSign change is not saved yet");
}

/// Signing a dynamic form's box and then cancelling takes back what its preSign script changed.
#[test]
fn cancelling_signing_takes_back_the_presign_scripts_changes() {
    let dir = dir().join("xfa-events-cancel");
    std::fs::create_dir_all(&dir).unwrap();
    let mut h = harness(dir.clone());
    open_xfa_signing_form(&mut h);
    let named = |h: &Harness<'static, PdfCraftApp>, n: &str| {
        let s = h.state();
        s.session.get(s.views[1].id).unwrap().form.iter().find(|f| f.name == n || f.name.ends_with(&format!(".{n}[0]"))).cloned().unwrap()
    };
    let sign = named(&h, "sign").name;
    let ctx_h = h.ctx.clone();
    h.state_mut().start_signing(&ctx_h, 0, None, Some(sign), None);
    h.run_steps(2);
    assert_eq!(named(&h, "when").value, ["signed"]);
    h.state_mut().sign_draft = None;
    h.run_steps(3);
    assert!(named(&h, "when").value.is_empty(), "taken back");
    assert!(!named(&h, "when").read_only(), "and unlocked again");
}

/// A digital signature can show the Fill & Sign signature or an image where the name would be.
#[test]
fn the_fill_and_sign_signature_or_an_image_shows_in_a_digital_signature() {
    use pdfcraft_ui_egui::SignGraphic;
    // PLAN: assumed the test crate reaches the framework through the `craft` facade.
    use craft::review::SavedSignature;
    let dir = dir().join("graphic");
    std::fs::create_dir_all(&dir).unwrap();
    let mut h = harness(dir.clone());
    let p12 = concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12");
    let cert = pdfcraft_engine::sign::pkcs12::open(&std::fs::read(p12).unwrap(), "test").unwrap().certificate;
    let sign_as = |h: &mut Harness<'static, PdfCraftApp>, rect: [f64; 4]| {
        let ctx_h = h.ctx.clone();
        h.state_mut().start_signing(&ctx_h, 0, Some(rect), None, None);
        let entry = h.state_mut().add_digital_id(p12, &cert);
        let d = h.state_mut().sign_draft.as_mut().unwrap();
        (d.selected, d.step, d.password) = (Some(entry), SignStep::SignAs, "test".into());
        h.run_steps(2);
    };

    // Without a saved Fill & Sign signature there is nothing to choose.
    sign_as(&mut h, [20.0, 110.0, 280.0, 140.0]);
    h.get_by_label("Graphic");
    assert!(h.get_by_label("Fill & Sign signature").accesskit_node().is_disabled(), "disabled without one");
    h.get_by_label("Cancel").click();
    h.run_steps(2);

    // The saved signature (typed here) takes the name's place.
    h.state_mut().signature = Some(SavedSignature::Typed("Grace Hopper".into()));
    sign_as(&mut h, [20.0, 110.0, 280.0, 140.0]);
    h.get_by_label("Fill & Sign signature").click();
    h.run_steps(2);
    assert_eq!(h.state().sign_draft.as_ref().unwrap().graphic, SignGraphic::FillSign);
    support::outside_menus(&h, "Sign").click();
    h.run_steps(6);
    let s = h.state();
    assert_eq!(s.sign_draft.as_ref().and_then(|d| d.error.clone()), None);
    let sig = s.session.get(s.views[0].id).unwrap().signatures.iter().find(|x| x.signed).cloned().unwrap();
    assert!(sig.visible && sig.status == SignatureStatus::Unknown, "{:?}", sig.details);
    // Remembered for the next signature, and across a restart.
    assert_eq!(s.sign_graphic, SignGraphic::FillSign);
    sign_as(&mut h, [20.0, 20.0, 280.0, 60.0]);
    assert_eq!(h.state().sign_draft.as_ref().unwrap().graphic, SignGraphic::FillSign);

    // An image (the picker's result is set directly: the file dialog is native).
    let image = craft::review::SignatureImage::new(60, 20, [200, 0, 0, 255].repeat(60 * 20));
    h.state_mut().sign_draft.as_mut().unwrap().graphic = SignGraphic::Image(image.clone());
    h.run_steps(2);
    h.get_by_label("Choose image…");
    support::outside_menus(&h, "Sign").click();
    h.run_steps(6);
    let s = h.state();
    assert_eq!(s.sign_draft.as_ref().and_then(|d| d.error.clone()), None);
    let signed = std::fs::read(dir.join("contract_signed.pdf")).unwrap();
    assert!(signed.windows(6).any(|w| w == b"/Image"), "the image is embedded");
    assert_eq!(s.session.get(s.views[0].id).unwrap().signatures.iter().filter(|x| x.signed).count(), 2);
    let mut fresh = crate::control::new_app();
    fresh.apply_settings(&s.settings_snapshot());
    assert_eq!(fresh.sign_graphic, SignGraphic::Image(image));
    // A saved choice that can't be read back falls back to the name.
    fresh.apply_settings(&pdfcraft_ui_egui::settings::import_json(r#"{"sign_graphic": {"Image": "not base64"}}"#).0);
    assert_eq!(fresh.sign_graphic, SignGraphic::Name);
}

/// The decoded text of every visible signature appearance (Helvetica forms) in a signed file.
fn stamped(path: &std::path::Path) -> String {
    use pdfcraft_cos::{Document, ObjRef, Object};
    let doc = Document::open(std::sync::Arc::new(std::fs::read(path).unwrap())).unwrap();
    let mut text = String::new();
    for num in doc.object_numbers() {
        if let Object::Stream(s) = &*doc.get(ObjRef { num, generation: 0 })
            && s.dict.name(b"Subtype") == Some(b"Form")
        {
            let content = String::from_utf8_lossy(&s.decoded().unwrap()).into_owned();
            if content.contains("/Helv") {
                text.push_str(&content);
            }
        }
    }
    text
}

/// A signature signed in German is stamped with German labels. In Simplified Chinese, whose
/// labels the signature's font can't draw, it is stamped with English ones and the dialog says
/// so under the preview: signing neither fails nor writes `?` for them.
#[test]
fn the_signature_labels_follow_the_interface_language() {
    if crate::support::skip_without_catalogs("the_signature_labels_follow_the_interface_language") {
        return;
    }
    use pdfcraft_ui_egui::i18n::{Lang, tr};
    let p12 = concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12");
    let cert = pdfcraft_engine::sign::pkcs12::open(&std::fs::read(p12).unwrap(), "test").unwrap().certificate;
    let note = "The labels are in English: the signature's font can't draw them in this language.";
    for (code, labels, in_english) in [("de", ["(Digital", "(Grund:", "(Datum:"], false), ("zh-hans", ["(Digitally", "(Reason:", "(Date:"], true)] {
        // Only the Chinese case needs a face that draws Chinese; German still runs without one.
        if in_english && crate::support::skip_without_glyphs("the_signature_labels_follow_the_interface_language", code, "") {
            continue;
        }
        let dir = dir().join(code);
        std::fs::create_dir_all(&dir).unwrap();
        let mut h = harness(dir.clone());
        let lang = Lang::from_code(code).unwrap();
        h.set_option("language", code).unwrap();
        let ctx_h = h.ctx.clone();
        h.state_mut().start_signing(&ctx_h, 0, Some([20.0, 110.0, 280.0, 180.0]), None, None);
        let entry = h.state_mut().add_digital_id(p12, &cert);
        {
            let d = h.state_mut().sign_draft.as_mut().unwrap();
            (d.selected, d.step, d.password, d.reason) = (Some(entry), SignStep::SignAs, "test".into(), "OK".into());
            d.appearance.reason = true;
        }
        h.run_steps(3);
        assert_eq!(h.query_all_by_label(tr(lang, note)).count(), usize::from(in_english), "{code}: the note under the preview");
        field(&h, tr(lang, "Sign")).click();
        h.run_steps(6);
        assert_eq!(h.state().sign_draft.as_ref().and_then(|d| d.error.clone()), None, "{code}");
        let content = stamped(&dir.join("contract_signed.pdf"));
        for label in labels {
            assert!(content.contains(label), "{code}: {label}: {content}");
        }
        assert!(!content.contains('?'), "{code}: {content}");
        assert_eq!(content.contains("Digitally") || content.contains("Reason"), in_english, "{code}: {content}");
    }
}

#[test]
fn os_store_identities_are_not_persisted() {
    let mut app = crate::control::new_app();
    app.set_option(&egui::Context::default(), "language", "en").unwrap();
    let reference = format!("keychain:{}", "ab".repeat(32));
    for path in ["windows:Store signer", &reference, "file-id.p12"] {
        app.digital_ids.push(pdfcraft_ui_egui::DigitalIdEntry {
            path: path.into(),
            name: "Signer".into(),
            sign_name: "Signer".into(),
            issuer: "Test issuer".into(),
            email: String::new(),
            expires: "2030.01.01".into(),
            unusable: None,
        });
    }
    // The preference keeps only a reference. The OS supplies the row again at the next signing.
    app.default_digital_id = Some(reference.clone());
    let saved = app.settings_snapshot();
    let settings = serde_json::to_value(&saved).unwrap();
    // Digital IDs are kept in the settings' signature table.
    let ids = &settings["signature"]["digital_ids"];
    assert_eq!(ids.as_array().unwrap().len(), 1);
    assert_eq!(ids[0]["path"], "file-id.p12");
    let mut restored = crate::control::new_app();
    restored.set_option(&egui::Context::default(), "language", "en").unwrap();
    restored.apply_settings(&toml::from_str(&toml::to_string(&saved).unwrap()).unwrap());
    assert_eq!(restored.digital_ids.len(), 1);
    assert_eq!(restored.digital_ids[0].path, "file-id.p12");
    assert_eq!(restored.default_digital_id.as_ref(), Some(&reference));
    restored.apply_settings(&Default::default());
    assert_eq!(restored.default_digital_id, Some(reference), "an unrelated settings import preserves the preference");
}

#[test]
fn windows_store_identity_does_not_ask_for_a_file_password() {
    let mut h = harness(dir());
    let ctx_h = h.ctx.clone();
    h.state_mut().start_signing(&ctx_h, 0, None, None, None);
    // A synthetic picker entry exercises the dialog without a real Windows identity.
    h.state_mut().digital_ids.push(pdfcraft_ui_egui::DigitalIdEntry {
        path: "windows:No Such Signer".into(),
        name: "Store signer".into(),
        sign_name: "Store signer".into(),
        issuer: "Test issuer".into(),
        email: String::new(),
        expires: "2030.01.01".into(),
        unusable: None,
    });
    let draft = h.state_mut().sign_draft.as_mut().unwrap();
    draft.step = SignStep::Choose;
    draft.selected = Some(0);
    h.run_steps(3);
    h.get_by_label("Continue").click();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Sign as \"Store signer\"");
    assert_eq!(h.query_all_by_label("Digital ID password").count(), 0);
    h.get_by_label("The key is in the Windows certificate store, which may ask to allow PdfCraft to use it.");
    support::outside_menus(&h, "Sign").click();
    h.run_steps(3);
    assert!(h.state().sign_draft.is_some());
    assert!(h.state().sign_draft.as_ref().unwrap().error.as_ref().unwrap().contains("Windows certificate store"));
}

/// A store certificate that can't sign is shown with its reason (so the user learns why an
/// identity Acrobat lists is missing, issue #179) but is never selected or chosen.
#[test]
fn an_unusable_id_is_shown_with_its_reason_and_cannot_be_chosen() {
    let mut h = harness(dir());
    // Not a `windows:` path: those are replaced by the real store listing when signing starts.
    h.state_mut().digital_ids.push(pdfcraft_ui_egui::DigitalIdEntry {
        path: "store-test:broken".into(),
        name: "Broken signer".into(),
        sign_name: "Broken signer".into(),
        issuer: String::new(),
        email: String::new(),
        expires: String::new(),
        unusable: Some("its private key can't be opened: the key is missing from its key store (Windows error 0x80090016)".into()),
    });
    let ctx_h = h.ctx.clone();
    h.state_mut().start_signing(&ctx_h, 0, None, None, None);
    h.run_steps(3);
    let draft = h.state().sign_draft.as_ref().unwrap();
    assert_eq!(draft.step, SignStep::Choose, "shown, with its reason, rather than skipped to Configure");
    assert_eq!(draft.selected, None);
    h.get_by_label("Broken signer").click();
    h.run_steps(3);
    assert_eq!(h.state().sign_draft.as_ref().unwrap().selected, None);
    h.get_by_label("Continue").click();
    h.run_steps(3);
    assert_eq!(h.state().sign_draft.as_ref().unwrap().step, SignStep::Choose);
    // A usable ID after it is the one selected to begin with.
    h.state_mut().digital_ids.push(pdfcraft_ui_egui::DigitalIdEntry {
        path: "store-test:fine".into(),
        name: "Working signer".into(),
        sign_name: "Working signer".into(),
        issuer: "Test issuer".into(),
        email: String::new(),
        expires: "2030.01.01".into(),
        unusable: None,
    });
    let ctx_h = h.ctx.clone();
    h.state_mut().start_signing(&ctx_h, 0, None, None, None);
    h.run_steps(3);
    assert_eq!(h.state().sign_draft.as_ref().unwrap().selected, Some(1));
}

/// A made-up picker entry: no key store or file is read for it.
fn picker_entry(path: &str, name: &str) -> pdfcraft_ui_egui::DigitalIdEntry {
    pdfcraft_ui_egui::DigitalIdEntry {
        path: path.into(),
        name: name.into(),
        sign_name: name.into(),
        issuer: "Test issuer".into(),
        email: String::new(),
        expires: "2030.01.01".into(),
        unusable: None,
    }
}

fn tab_to(h: &mut Harness<'static, PdfCraftApp>, role: egui::accesskit::Role, label: &str) {
    for _ in 0..8 {
        if h.get_by_role_and_label(role, label).is_focused() {
            return;
        }
        h.key_press(egui::Key::Tab);
        h.run_steps(2);
    }
    assert!(h.get_by_role_and_label(role, label).is_focused(), "Tab did not reach {label}");
}

/// Signing starts on the default digital ID, not on the first one. When the default is not
/// listed (its smart card isn't connected) it starts on none, so Continue has nothing to go on
/// with and no other ID is used in its place.
#[test]
fn signing_starts_on_the_default_digital_id_and_on_none_when_it_is_not_listed() {
    let mut h = harness(dir());
    let selected = |h: &Harness<'static, PdfCraftApp>| h.state().sign_draft.as_ref().and_then(|d| d.selected);
    // Two certificates can have the same display name, and the store can return them in a different order.
    h.state_mut().digital_ids.push(picker_entry("store-test:login", "Test User"));
    h.state_mut().digital_ids.push(picker_entry("store-test:signing", "Test User"));
    h.state_mut().default_digital_id = Some("store-test:signing".into());
    h.start_signing(0, None, None, None);
    h.run_steps(3);
    assert_eq!(selected(&h), Some(1));
    assert!(h.get_by(|n| n.role() == egui::accesskit::Role::ListItem && n.is_selected() == Some(true)).is_focused());
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().sign_draft.as_ref().unwrap().step, SignStep::SignAs);
    assert_eq!(selected(&h), Some(1));

    h.state_mut().digital_ids.swap(0, 1);
    h.start_signing(0, None, None, None);
    h.run_steps(3);
    assert_eq!(selected(&h), Some(0));
    h.key_press(egui::Key::Escape);
    h.run_steps(3);

    h.state_mut().digital_ids.remove(0);
    h.start_signing(0, None, None, None);
    h.run_steps(3);
    assert_eq!(selected(&h), None);
    let warning = h.get_by_label_contains("Your default digital ID is not available");
    assert_eq!(warning.accesskit_node().live(), egui::accesskit::Live::Polite);
    assert!(h.get_by_role_and_label(egui::accesskit::Role::List, "Digital IDs").is_focused());
    assert!(h.get_by_label("Continue").accesskit_node().is_disabled());
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(selected(&h), None);
    h.get_by_label("Continue").click();
    h.run_steps(3);
    assert_eq!(h.state().sign_draft.as_ref().map(|d| d.step), Some(SignStep::Choose));
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(3);
    assert_eq!(selected(&h), Some(0));
    assert_eq!(h.state().default_digital_id.as_deref(), Some("store-test:signing"));
}

/// An unplugged card can leave the list empty. A store can also list a certificate with an
/// unusable key. Neither case should send the person to create an ID just to clear the default.
#[test]
fn an_unavailable_default_can_be_cleared_even_without_any_usable_ids() {
    for listed in [false, true] {
        let mut h = harness(dir());
        let mut entry = picker_entry("store-test:card", "Test signer");
        h.state_mut().default_digital_id = Some(entry.path.clone());
        if listed {
            entry.unusable = Some("The key is unavailable".into());
            h.state_mut().digital_ids.push(entry);
        }
        h.start_signing(0, None, None, None);
        h.run_steps(3);
        h.get_by_label_contains("Your default digital ID is not available");
        assert!(h.get_by_label("Continue").accesskit_node().is_disabled());
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        assert!(h.execute("sign.default_id"));
        h.run_steps(3);
        h.get_by_label_contains("Your default digital ID is not available");
        assert!(h.get_by_label("Set as Default").accesskit_node().is_disabled());
        h.get_by_label("Configure New Digital ID").click();
        h.run_steps(4);
        h.get_by_label("Back").click();
        h.run_steps(4);
        h.get_by_label("No Default").click();
        h.run_steps(3);
        assert!(h.state().default_digital_id.is_none());
        assert!(h.state().sign_draft.is_none());
    }
}

/// A one-off choice in the signing dialog must not change the default unless the box is ticked.
#[test]
fn the_default_checkbox_follows_the_selected_id_and_saves_the_choice_independently_of_signing() {
    use egui::accesskit::{Role, Toggled};
    let mut h = harness(dir());
    let label = "Use as my default digital ID";
    h.state_mut().digital_ids.push(picker_entry("login.p12", "Login"));
    h.state_mut().digital_ids.push(picker_entry("sign.p12", "Signing"));
    h.start_signing(0, None, None, None);
    h.run_steps(3);
    h.get_by_label("Signing").click();
    h.run_steps(3);
    tab_to(&mut h, Role::CheckBox, label);
    h.key_press(egui::Key::Space);
    h.run_steps(3);
    assert_eq!(h.get_by_label(label).accesskit_node().toggled(), Some(Toggled::True));
    h.get_by_label("Login").click();
    h.run_steps(3);
    assert_eq!(h.get_by_label(label).accesskit_node().toggled(), Some(Toggled::False));
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    h.start_signing(0, None, None, None);
    h.run_steps(3);
    assert_eq!(h.state().sign_draft.as_ref().unwrap().selected, Some(1));
    // Removing a one-off choice should return to the saved ID, even when it is not first.
    h.state_mut().digital_ids.push(picker_entry("temp.p12", "Temporary"));
    h.run_steps(3);
    h.get_by_label("Temporary").click();
    h.run_steps(3);
    assert!(h.state_mut().remove_digital_id(2));
    h.run_steps(3);
    assert_eq!(h.state().sign_draft.as_ref().unwrap().selected, Some(1));
    h.get_by_label(label).click();
    h.run_steps(3);
    assert!(h.state().default_digital_id.is_none());
}

/// Default digital ID… from the keyboard: the list takes focus, the arrow keys move through it,
/// Enter makes the row the default and closes the dialog, and No Default is reached with Tab.
/// The dialog never goes on to sign.
#[test]
fn the_default_digital_id_is_chosen_and_cleared_from_the_keyboard_without_signing() {
    use egui::accesskit::Role;
    let mut h = harness(dir());
    h.state_mut().close_tab(0);
    h.run_steps(3);
    assert!(h.state().views.is_empty());
    h.state_mut().digital_ids.push(picker_entry("store-test:login", "Test User (login)"));
    h.state_mut().digital_ids.push(picker_entry("store-test:signing", "Test User (document signing)"));
    h.key_press(egui::Key::Tab);
    h.run_steps(2);
    let opener = h.ctx.memory(|m| m.focused()).expect("a control on Home has focus");
    assert!(h.execute("sign.default_id"));
    h.run_steps(3);
    h.get_by_role_and_label(Role::Dialog, "Default Digital ID");
    assert!(h.get_by_role_and_label(Role::List, "Digital IDs").is_focused());
    assert!(h.get_by_label("Set as Default").accesskit_node().is_disabled());
    assert!(h.get_by_label("No Default").accesskit_node().is_disabled());
    for _ in 0..2 {
        h.key_press(egui::Key::ArrowDown);
        h.run_steps(3);
    }
    assert!(h.get_by_role_and_label(Role::ListItem, "Test User (document signing)").is_focused());
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().default_digital_id.as_deref(), Some("store-test:signing"));
    assert!(h.state().sign_draft.is_none(), "the dialog closes; it does not go on to Sign as");
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(opener));

    // Escape returns to the opener and keeps the choice.
    assert!(h.execute("sign.default_id"));
    h.run_steps(3);
    h.key_press(egui::Key::ArrowUp);
    h.run_steps(2);
    assert_eq!(h.state().sign_draft.as_ref().unwrap().selected, Some(0));
    assert!(h.get_by_role_and_label(Role::ListItem, "Test User (login)").is_focused());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(opener));
    assert_eq!(h.state().default_digital_id.as_deref(), Some("store-test:signing"));

    // It opens on the default the next time, and Tab reaches No Default.
    assert!(h.execute("sign.default_id"));
    h.run_steps(3);
    assert_eq!(h.state().sign_draft.as_ref().and_then(|d| d.selected), Some(1));
    h.get_by(|n| n.role() == Role::ListItem && n.label().is_some_and(|s| s.starts_with("Test User (document signing)") && s.contains("Default")));
    tab_to(&mut h, Role::Button, "No Default");
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!((h.state().default_digital_id.clone(), h.state().sign_draft.is_some()), (None, false));
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(opener));
}

/// No usable cross-reference data, so the file is rebuilt from object headers, and its page draws
/// both `4 0 obj` and a later `4 1 obj`: two generations of one object number.
const REBUILT_TWO_GENERATIONS: &[u8] = b"%PDF-1.7
1 0 obj
<< /Type /Catalog /Pages 2 0 R >>
endobj
2 0 obj
<< /Type /Pages /Kids [3 0 R] /Count 1 >>
endobj
3 0 obj
<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents [4 0 R 4 1 R] >>
endobj
4 0 obj
<< /Length 25 >>
stream
0 0 0 rg 10 10 80 80 re f
endstream
endobj
4 1 obj
<< /Length 27 >>
stream
1 0 0 rg 120 120 20 20 re f
endstream
endobj
trailer
<< /Size 5 /Root 1 0 R >>
startxref
999999
%%EOF
";

/// #6759: a repaired file that has to be saved before it is signed is refused as signing starts,
/// before the signer picks a digital ID, types its password and chooses where to save.
#[test]
fn a_repaired_file_to_save_first_is_refused_when_signing_starts() {
    let mut h = harness_with(dir(), REBUILT_TWO_GENERATIONS);
    let ctx_h = h.ctx.clone();
    h.state_mut().start_signing(&ctx_h, 0, None, None, None);
    h.run_steps(3);
    assert!(h.state().sign_draft.is_none(), "no signing dialog opens");
    assert!(h.query_by_label_contains("save it first").is_some(), "the notice says to save the file first");
}

/// Issue #1396: an imported digital ID can be removed from Sign with a Digital ID, after a
/// confirmation, and its file stays where it was.
#[test]
fn an_imported_digital_id_can_be_removed() {
    let dir = dir().join("remove");
    std::fs::create_dir_all(&dir).unwrap();
    let p12 = dir.join("signer.p12");
    std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12"), &p12).unwrap();
    let mut h = harness(dir.clone());
    assert!(h.execute("sign.certify_invisible"));
    h.run_steps(2);
    {
        let d = h.state_mut().sign_draft.as_mut().unwrap();
        d.new_id.create = false;
        d.new_id.file = p12.to_string_lossy().into_owned();
        d.new_id.file_password = "test".into();
    }
    h.run_steps(1);
    h.get_by_label("Continue").click();
    h.run_steps(4);
    assert_eq!(h.state().digital_ids.len(), 1);
    assert_eq!(h.state().sign_draft.as_ref().map(|d| d.step), Some(SignStep::Choose));
    h.get_by_label("Use as my default digital ID").click();
    h.run_steps(3);
    assert!(h.state().default_digital_id.is_some());

    // Remove asks first, and Cancel keeps the ID. The dialog changes size with the question;
    // egui centres it from the previous frame's size, so let it settle before each click.
    h.get_by_label("Remove").click();
    h.run_steps(4);
    h.get_by_label("Remove \"Test Signer EC\" from this list? The file itself is not deleted.");
    // The question's Cancel comes before the dialog's own.
    h.get_all_by_label("Cancel").next().unwrap().click();
    h.run_steps(4);
    assert!(h.query_by_label_contains("from this list?").is_none());
    assert_eq!(h.state().digital_ids.len(), 1);
    assert!(h.state().default_digital_id.is_some());

    h.get_by_label("Remove").click();
    h.run_steps(4);
    // The question's Remove comes before the dialog's own, as its Cancel does.
    h.get_all_by_label("Remove").next().unwrap().click();
    h.run_steps(3);
    assert!(h.state().digital_ids.is_empty());
    assert!(h.state().default_digital_id.is_none());
    assert!(p12.exists(), "the file itself is not deleted");
    // With no IDs left the dialog offers to configure one.
    assert_eq!(h.state().sign_draft.as_ref().map(|d| d.step), Some(SignStep::Configure));
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Configure a Digital ID for Signing");
}

/// Sign-and-save must use the same destination metadata policy as Save As.
#[cfg(target_os = "macos")]
#[test]
fn signing_preserves_destination_opening_attributes() {
    let dir = dir();
    let dest = dir.join("contract_signed.pdf");
    std::fs::write(&dest, FIXTURE).unwrap();
    xattr::set(&dest, "com.apple.LaunchServices.OpenWith", b"existing binding").unwrap();
    xattr::set(&dest, "com.apple.quarantine", b"0082;1234;Preview;").unwrap();
    let mut h = harness(dir.clone());
    let p12 = concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12");
    let cert = pdfcraft_engine::sign::pkcs12::open(&std::fs::read(p12).unwrap(), "test").unwrap().certificate;
    let ctx_h = h.ctx.clone();
    h.state_mut().start_signing(&ctx_h, 0, None, None, None);
    let entry = h.state_mut().add_digital_id(p12, &cert);
    let d = h.state_mut().sign_draft.as_mut().unwrap();
    (d.selected, d.step, d.password) = (Some(entry), SignStep::SignAs, "test".into());
    h.run_steps(2);
    support::outside_menus(&h, "Sign").click();
    h.run_steps(6);
    assert!(h.state().session.get(h.state().views[0].id).unwrap().signatures.iter().any(|s| s.signed));
    assert_eq!(xattr::get(&dest, "com.apple.LaunchServices.OpenWith").unwrap(), Some(b"existing binding".to_vec()));
    assert_eq!(xattr::get(&dest, "com.apple.quarantine").unwrap(), Some(b"0082;1234;Preview;".to_vec()));
    let _ = std::fs::remove_dir_all(dir);
}

/// #4221: the validation outline and mark drawn over a signed signature widget can be turned off
/// in Preferences (or `--signature-badges false`), leaving the signer's own appearance uncovered;
/// the signature stays valid and the setting is kept.
#[test]
fn the_validation_marks_over_signatures_can_be_turned_off() {
    let p12 = concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12");
    let digital_id = pdfcraft_engine::sign::pkcs12::open(&std::fs::read(p12).unwrap(), "test").unwrap();
    let mut s = pdfcraft_engine::Session::new();
    let id = s.open("contract.pdf", None, std::sync::Arc::new(FIXTURE.to_vec()), None).unwrap();
    let widget = [20.0, 20.0, 180.0, 60.0];
    let opts = pdfcraft_engine::SignOptions { page: 0, rect: Some(widget), ..Default::default() };
    let signed = s.sign(id, &digital_id, opts).unwrap();
    let (bytes, cert) = (signed.to_vec(), digital_id.certificate.clone());
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "contract.pdf", None, bytes).expect("opens");
            app.session.set_trusted_certificates(vec![cert]);
            app
        }
    });
    h.run_steps(4);
    // The outline is a rectangle stroked just outside the widget's box on screen.
    let outlines = |h: &Harness<'static, PdfCraftApp>| {
        let (a, b) = (at(h, widget[0] as f32, widget[3] as f32), at(h, widget[2] as f32, widget[1] as f32));
        let boxed = egui::Rect::from_two_pos(a, b).expand(2.0);
        h.output()
            .shapes
            .iter()
            .filter(|c| match &c.shape {
                egui::Shape::Rect(r) => r.stroke.width == 2.0 && (r.rect.min - boxed.min).length() < 1.0 && (r.rect.max - boxed.max).length() < 1.0,
                _ => false,
            })
            .count()
    };
    // The status mark is the Valid icon, tinted green and drawn inside the widget's box.
    let green = egui::Color32::from_rgb(0x00, 0x6E, 0x5C);
    let marks = |h: &Harness<'static, PdfCraftApp>| {
        let (a, b) = (at(h, widget[0] as f32, widget[3] as f32), at(h, widget[2] as f32, widget[1] as f32));
        let boxed = egui::Rect::from_two_pos(a, b).expand(1.0);
        h.output()
            .shapes
            .iter()
            .filter(|c| boxed.contains_rect(c.shape.visual_bounding_rect()))
            .filter(|c| match &c.shape {
                egui::Shape::Mesh(m) => m.vertices.iter().any(|v| v.color == green),
                egui::Shape::Rect(r) => r.fill == green,
                _ => false,
            })
            .count()
    };
    // Hovering the mark shows the verdict.
    let hover_says_valid = |h: &mut Harness<'static, PdfCraftApp>| {
        let centre = at(h, (widget[0] + widget[2]) as f32 / 2.0, (widget[1] + widget[3]) as f32 / 2.0);
        h.hover_at(centre);
        h.run_steps(2);
        h.query_by_label("Signature is valid").is_some()
    };
    let status = |h: &Harness<'static, PdfCraftApp>| {
        let s = h.state();
        s.session.get(s.views[0].id).unwrap().signatures.iter().find(|x| x.signed).map(|x| x.status)
    };
    assert!(h.state().show_signature_badges, "on by default");
    assert_eq!(status(&h), Some(SignatureStatus::Valid));
    assert_eq!(outlines(&h), 1, "the valid signature is outlined");
    assert!(marks(&h) > 0, "and carries the status mark");
    assert!(hover_says_valid(&mut h), "whose hover gives the verdict");

    h.state_mut().set_option(&egui::Context::default(), "signature-badges", "false").unwrap();
    h.run_steps(2);
    assert_eq!(outlines(&h), 0, "no outline once the marks are off");
    assert_eq!(marks(&h), 0, "no status mark either");
    assert!(!hover_says_valid(&mut h), "and no hover over where it was");
    assert_eq!(status(&h), Some(SignatureStatus::Valid), "validation is unchanged");
    h.get_by_label("Signed and all signatures are valid.");

    // Kept in the settings, and turned back on.
    let mut restored = crate::control::new_app();
    restored.apply_settings(&h.state().settings_snapshot());
    assert!(!restored.show_signature_badges);
    h.state_mut().set_option(&egui::Context::default(), "signature-badges", "true").unwrap();
    h.run_steps(2);
    assert_eq!(outlines(&h), 1);
    assert!(marks(&h) > 0);
    assert!(hover_says_valid(&mut h));
    assert_eq!(
        h.state_mut().set_option(&egui::Context::default(), "signature-badges", "maybe"),
        Err("signature-badges must be true or false".into())
    );
}

/// The signature problem banner ("At least one signature has problems.") gets a Dismiss button
/// (#8637): the reader can hide it instead of it taking up screen space for good.
#[test]
fn the_signature_problem_banner_can_be_dismissed() {
    let dir = dir().join("dismiss-banner");
    std::fs::create_dir_all(&dir).unwrap();
    let mut h = harness(dir.clone());
    create_signing_id(&mut h);
    sign_with_created_id(&mut h, &dir);
    // The signature's verdict is Unknown, so the problem banner shows.
    h.get_by_label("At least one signature has problems.");
    // Dismiss it (scoped to this bar: other notice bars have Dismiss buttons too).
    h.get_by_label("At least one signature has problems.").get_by_label("Dismiss").click();
    h.run_steps(2);
    assert!(h.query_by_label_contains("signature has problems").is_none(), "the signature banner can be dismissed");
    // A redraw doesn't bring it back.
    h.state_mut().views[0].invalidate_content();
    h.run_steps(2);
    assert!(h.query_by_label_contains("signature has problems").is_none(), "the dismissed signature banner stays dismissed");
}

/// When the signature verdict changes after dismissal, the banner reappears with
/// the new verdict (#8637).
#[test]
fn the_signature_banner_reappears_when_the_verdict_changes() {
    let dir = dir().join("dismiss-banner-verdict");
    std::fs::create_dir_all(&dir).unwrap();
    let mut h = harness(dir.clone());
    create_signing_id(&mut h);
    sign_with_created_id(&mut h, &dir);
    // The signature's verdict is Unknown, so the problem banner shows.
    h.get_by_label("At least one signature has problems.");
    // Dismiss it (scoped to this bar: other notice bars have Dismiss buttons too).
    h.get_by_label("At least one signature has problems.").get_by_label("Dismiss").click();
    h.run_steps(2);
    assert!(h.query_by_label_contains("signature has problems").is_none(), "the signature banner can be dismissed");
    // Trust the signer: the verdict changes from Unknown to Valid, clearing the
    // dismissal so a new banner shows. Click the signature's row in the panel.
    {
        use egui::accesskit::Role;
        h.query_all_by_label_contains("Signed by Grace Hopper")
            .find(|n| matches!(n.accesskit_node().role(), Role::ListItem | Role::TreeItem | Role::Row))
            .expect("the signature's row in the Signatures panel")
            .click();
    }
    h.run_steps(2);
    h.get_by_label("Add to trusted certificates").click();
    h.run_steps(3);
    h.get_by_label("Signed and all signatures are valid.");
}

/// A dismissal survives a reload of the same signed document (#8637): replacing the
/// document keeps the key, and the frames around the reload still show a signature bar,
/// so the bar's "no signature" branch doesn't clear it.
#[test]
fn the_signature_dismissal_survives_a_reload() {
    let dir = dir().join("dismiss-banner-reload");
    std::fs::create_dir_all(&dir).unwrap();
    let mut h = harness(dir.clone());
    create_signing_id(&mut h);
    sign_with_created_id(&mut h, &dir);
    h.get_by_label("At least one signature has problems.");
    // Dismiss it (scoped to this bar: other notice bars have Dismiss buttons too).
    h.get_by_label("At least one signature has problems.").get_by_label("Dismiss").click();
    h.run_steps(2);
    assert!(h.query_by_label_contains("signature has problems").is_none(), "the banner is dismissed");
    // Replace the document in place with the same signed bytes, as a file-change reload does.
    let ctx = h.ctx.clone();
    let id = h.state().views[0].id;
    let info = h.state().session.get(id).unwrap().info.clone();
    h.state_mut().views[0].document_replaced(&ctx, &info);
    h.run_steps(2);
    assert!(h.query_by_label_contains("signature has problems").is_none(), "a reload of the same signed document keeps the dismissal");
}

/// Dismissing the signature banner of a signed form hides that banner alone (#8637): the form
/// notice it stood in front of shows, with Highlight fields, and a changed verdict still brings
/// the signature banner back.
#[test]
fn dismissing_the_signature_banner_of_a_signed_form_reveals_the_form_notice() {
    let dir = dir().join("dismiss-banner-form");
    std::fs::create_dir_all(&dir).unwrap();
    let mut h = harness_with(dir.clone(), FORM_FIXTURE);
    create_signing_id(&mut h);
    sign_with_created_id(&mut h, &dir);
    // The signature banner stands in front of the form notice.
    assert!(h.query_by_label_contains("interactive form fields").is_none(), "one notice bar at a time");
    h.get_by_label("At least one signature has problems.").get_by_label("Dismiss").click();
    h.run_steps(2);
    assert!(h.query_by_label_contains("signature has problems").is_none(), "the signature banner is dismissed");
    h.get_by_label_contains("interactive form fields");
    // The bar's field-highlight toggle, whichever way it is set.
    assert!(
        h.query_by_label("Highlight fields").is_some() || h.query_by_label("Hide field highlights").is_some(),
        "the form notice keeps its field-highlight control"
    );
    // It stays that way on later frames.
    h.state_mut().views[0].invalidate_content();
    h.run_steps(2);
    assert!(h.query_by_label_contains("signature has problems").is_none(), "the dismissal holds");
    h.get_by_label_contains("interactive form fields");
    // Trusting the signer changes the verdict: the signature banner is back in front.
    {
        use egui::accesskit::Role;
        h.query_all_by_label_contains("Signed by Grace Hopper")
            .find(|n| matches!(n.accesskit_node().role(), Role::ListItem | Role::TreeItem | Role::Row))
            .expect("the signature's row in the Signatures panel")
            .click();
    }
    h.run_steps(2);
    h.get_by_label("Add to trusted certificates").click();
    h.run_steps(3);
    h.get_by_label("Signed and all signatures are valid.");
    assert!(h.query_by_label_contains("interactive form fields").is_none(), "the signature banner is in front again");
}

/// [`WITH_FIELD`] with its signature field read-only (`/Ff 1`).
const READ_ONLY_FIELD: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [6 0 R] >> >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Annots [6 0 R] >> endobj
6 0 obj << /Type /Annot /Subtype /Widget /FT /Sig /T (Approver) /Ff 1 /Rect [20 20 280 80] /P 3 0 R /F 4 >> endobj
trailer << /Root 1 0 R >>
%%EOF";

/// The expanded Signatures panel entry of `pdf`'s unsigned field `Approver`.
fn unsigned_entry(pdf: &'static [u8]) -> Harness<'static, PdfCraftApp> {
    let mut h = harness_with(dir(), pdf);
    h.state_mut().set_option(&egui::Context::default(), "panel", "signatures").unwrap();
    h.run_steps(3);
    h.get_by_label("Unsigned signature field: Approver").click();
    h.run_steps(3);
    h
}

/// An unsigned field's entry offers to sign it, but a read-only one says why it can't be signed
/// instead, and offers nothing the signer would refuse (#9440).
#[test]
fn the_signatures_panel_offers_no_signing_for_a_read_only_field() {
    let h = unsigned_entry(WITH_FIELD);
    assert!(h.query_all_by_label("Sign this field…").next().is_some(), "a field that can be signed offers to sign it");
    assert!(h.query_by_label("This field is read-only, so it can't be signed.").is_none());
    let h = unsigned_entry(READ_ONLY_FIELD);
    h.get_by_label("This field is read-only, so it can't be signed.");
    assert_eq!(h.query_all_by_label("Sign this field…").count(), 0, "no sign action for a read-only field");
}

/// Clicking a read-only signature field asks for no Digital ID: it says the field is read-only.
#[test]
fn clicking_a_read_only_signature_field_does_not_start_signing() {
    let mut h = harness(dir());
    let ctx_h = h.ctx.clone();
    h.state_mut().open_bytes(&ctx_h, "form.pdf", None, READ_ONLY_FIELD.to_vec()).unwrap();
    h.state_mut().active = Some(1);
    h.run_steps(6);
    let p = field_centre(&h);
    h.hover_at(p);
    h.run_steps(1);
    h.drag_at(p);
    h.run_steps(1);
    h.drop_at(p);
    h.run_steps(3);
    assert!(h.state().sign_draft.is_none(), "signing does not start");
    h.get_by_label("Approver is read-only");
}
