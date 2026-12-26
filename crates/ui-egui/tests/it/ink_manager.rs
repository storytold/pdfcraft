//! Print production ▸ Ink Manager: the dialog lists the inks, applies the choices as one undoable
//! edit, changes nothing on Cancel, and follows the active document.

use crate::support::{self, AppHarness as _};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use pdfcraft_ui_egui::PdfCraftApp;

fn pdf_name(n: &str) -> String {
    n.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("#{b:02X}") }).collect()
}

fn pdf(spots: &[&str]) -> Vec<u8> {
    let spaces: String = spots.iter().enumerate().map(|(i, n)| format!("/S{i} [/Separation /{} /DeviceCMYK 5 0 R] ", pdf_name(n))).collect();
    build(&spaces, spots.len(), "", "", &[])
}

/// A page painting with `count` colour spaces `/S0`.., defined by `spaces`, with extra catalog and
/// page entries and extra objects numbered from 6.
fn build(spaces: &str, count: usize, catalog: &str, page: &str, more: &[String]) -> Vec<u8> {
    let content: String = (0..count).map(|i| format!("/S{i} cs 1 scn {} 0 40 40 re f ", i * 50)).collect();
    let mut objs = vec![
        format!("<< /Type /Catalog /Pages 2 0 R {catalog}>>"),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 400 200] >>".to_owned(),
        format!("<< /Type /Page /Parent 2 0 R /Contents 4 0 R {page}/Resources << /ColorSpace << {spaces}>> >> >>"),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 0 1 0] /N 1 >>".to_owned(),
    ];
    objs.extend_from_slice(more);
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

/// A document whose only signature field is signed.
fn signed_pdf(spots: &[&str]) -> Vec<u8> {
    let spaces: String = spots.iter().enumerate().map(|(i, n)| format!("/S{i} [/Separation /{} /DeviceCMYK 5 0 R] ", pdf_name(n))).collect();
    let field = "<< /Type /Annot /Subtype /Widget /FT /Sig /T (Sig) /V 7 0 R /Rect [20 20 180 60] /P 3 0 R >>".to_owned();
    let sig = "<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /ByteRange [0 1 2 1] /Contents <00> >>".to_owned();
    build(&spaces, spots.len(), "/AcroForm << /Fields [6 0 R] >> ", "/Annots [6 0 R] ", &[field, sig])
}

/// A document that opens with only printing allowed.
fn restricted_pdf(spots: &[&str]) -> Vec<u8> {
    let mut doc = pdfcraft_cos::Document::open(std::sync::Arc::new(pdf(spots))).unwrap();
    doc.set_encryption(&pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes256,
        user_password: "",
        owner_password: "owner",
        permissions: 0b0100,
        encrypt_metadata: true,
        seed: [5; 32],
    })
    .unwrap();
    pdfcraft_cos::write_full(&doc, &Default::default()).unwrap()
}

fn harness(bytes: Vec<u8>) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1920.0, 1080.0)).build_eframe(move |cc| {
        support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "inks.pdf", None, bytes.clone()).expect("opens");
        app
    });
    h.run_steps(4);
    h
}

fn names(h: &Harness<'static, PdfCraftApp>) -> Vec<String> {
    let id = h.state().views[0].id;
    h.state().session.get(id).and_then(|d| d.inks()).map(|l| l.inks.into_iter().map(|i| i.name).collect()).unwrap_or_default()
}

fn choose(h: &mut Harness<'static, PdfCraftApp>, ink: &str, what: &str) {
    h.get_by_label(&format!("Prints as, {ink}")).click();
    h.run_steps(2);
    h.get_by_label(what).click();
    h.run_steps(2);
}

#[test]
fn applying_the_choices_is_one_undo_step_and_cancel_changes_nothing() {
    let mut h = harness(pdf(&["Gold", "Navy", "Silver"]));
    let id = h.state().views[0].id;
    assert!(h.execute("prepress.ink_manager"));
    h.run_steps(3);
    h.get_by_label("Gold");
    h.get_by_label("Navy");
    choose(&mut h, "Navy", "Convert to process colour");
    choose(&mut h, "Gold", "Print as Black");
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.state().dialogs.is_empty(), "Cancel closes the dialog");
    assert_eq!(names(&h).len(), 3, "and changes nothing");
    assert!(h.state().session.get(id).unwrap().can_undo().is_none());
    assert!(h.execute("prepress.ink_manager"));
    h.run_steps(3);
    choose(&mut h, "Navy", "Convert to process colour");
    choose(&mut h, "Gold", "Print as Black");
    h.get_by_label("Apply").click();
    h.run_steps(3);
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), Some("Ink Manager"));
    assert_eq!(names(&h).into_iter().filter(|n| n == "Silver").count(), 1, "the ink left alone stays: {:?}", names(&h));
    assert!(!names(&h).iter().any(|n| n == "Gold"), "Gold now prints as Black: {:?}", names(&h));
    h.undo();
    assert!(names(&h).iter().any(|n| n == "Gold"), "one undo brings it back: {:?}", names(&h));
    assert!(h.state().session.get(id).unwrap().can_undo().is_none());
}

#[test]
fn choices_that_cannot_be_applied_leave_apply_unavailable() {
    let mut h = harness(pdf(&["Gold", "Navy"]));
    let id = h.state().views[0].id;
    assert!(h.execute("prepress.ink_manager"));
    h.run_steps(3);
    choose(&mut h, "Gold", "Print as Navy");
    choose(&mut h, "Navy", "Print as Gold");
    h.get_by_label("Apply").click();
    h.run_steps(3);
    assert!(!h.state().dialogs.is_empty(), "the dialog stays open");
    assert!(h.state().session.get(id).unwrap().can_undo().is_none(), "and nothing changed");
}

#[test]
fn a_document_with_no_spot_inks_says_so() {
    let mut h = harness(pdf(&[]));
    assert!(h.execute("prepress.ink_manager"));
    h.run_steps(3);
    h.get_by_label("No colour space in this document names an ink.");
}

#[test]
fn another_document_opened_under_the_dialog_closes_it_without_changing_either() {
    let mut h = harness(pdf(&["Gold"]));
    assert!(h.execute("prepress.ink_manager"));
    h.run_steps(3);
    choose(&mut h, "Gold", "Convert to process colour");
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, "other.pdf", None, pdf(&["Rose"])).expect("opens");
    h.run_steps(4);
    assert!(h.state().dialogs.is_empty(), "the dialog closed with the document change");
    let first = h.state().views[0].id;
    assert!(h.state().session.get(first).unwrap().can_undo().is_none());
    assert_eq!(h.state().session.get(first).and_then(|d| d.inks()).map(|l| l.inks.len()), Some(1));
}

fn apply_is_off(h: &Harness<'static, PdfCraftApp>) -> bool {
    h.get_by_label("Apply").accesskit_node().is_disabled()
}

#[test]
fn a_signed_document_keeps_apply_off_and_says_why() {
    let mut h = harness(signed_pdf(&["Gold", "Navy"]));
    let id = h.state().views[0].id;
    assert!(h.state().session.get(id).unwrap().is_signed(), "the fixture is signed");
    assert!(h.execute("prepress.ink_manager"));
    h.run_steps(3);
    h.get_by_label("The document is signed. A change that needs the file rewritten is refused, and nothing is changed.");
    choose(&mut h, "Gold", "Print as Black");
    assert!(apply_is_off(&h), "a signed document can't be applied");
    assert!(h.state().session.get(id).unwrap().can_undo().is_none());
}

#[test]
fn a_document_that_forbids_modification_cannot_open_the_ink_manager() {
    let mut h = harness(restricted_pdf(&["Gold", "Navy"]));
    let id = h.state().views[0].id;
    assert!(!h.state().session.get(id).unwrap().allows_modification(), "the fixture forbids modification");
    assert!(!h.execute("prepress.ink_manager"), "the command is unavailable");
    h.run_steps(3);
    assert!(h.state().dialogs.is_empty(), "no dialog opened");
    assert!(h.state().session.get(id).unwrap().can_undo().is_none());
}

#[test]
fn all_and_none_are_never_offered_as_spot_inks() {
    // /Separation /All and a DeviceN naming /All and /None are not inks to convert or alias.
    let spaces = "/S0 [/Separation /All /DeviceCMYK 5 0 R] /S1 [/DeviceN [/Gold /None /All] /DeviceCMYK 5 0 R] ";
    let mut h = harness(build(spaces, 2, "", "", &[]));
    let id = h.state().views[0].id;
    assert_eq!(names(&h), vec!["Gold".to_owned()], "only the real ink is listed");
    assert!(h.execute("prepress.ink_manager"));
    h.run_steps(3);
    h.get_by_label("Prints as, Gold");
    assert!(h.query_by_label("Prints as, All").is_none() && h.query_by_label("Prints as, None").is_none());
    choose(&mut h, "Gold", "Print as Black");
    assert!(h.query_by_label("Print as All").is_none() && h.query_by_label("Print as None").is_none());
    h.get_by_label("Apply").click();
    h.run_steps(3);
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), Some("Ink Manager"));
}

#[test]
fn a_conversion_the_engine_refuses_says_why_instead_of_nothing_needed_changing() {
    // Gold shares its DeviceN space with Silver, so converting Gold alone is refused.
    let spaces = "/S0 [/DeviceN [/Gold /Silver] /DeviceCMYK 5 0 R] ";
    let mut h = harness(build(spaces, 1, "", "", &[]));
    let id = h.state().views[0].id;
    assert!(h.execute("prepress.ink_manager"));
    h.run_steps(3);
    choose(&mut h, "Gold", "Convert to process colour");
    h.get_by_label("Apply").click();
    h.run_steps(4);
    assert!(h.state().session.get(id).unwrap().can_undo().is_none(), "nothing changed");
    let notice = support::shown_notice(&h).unwrap_or_default();
    assert!(notice.contains("Gold was not converted") && notice.contains("Silver"), "the refusal is named: {notice:?}");
}

/// Renders the dialog for review when `PDFCRAFT_INK_SHOTS` names a folder; otherwise a no-op.
#[test]
fn dialog_screenshots_for_review() {
    let Ok(dir) = std::env::var("PDFCRAFT_INK_SHOTS") else { return };
    let dir = std::path::PathBuf::from(dir);
    let shot = |h: &mut Harness<'static, PdfCraftApp>, name: &str| {
        let _gpu = crate::gpu();
        h.render().unwrap().save(dir.join(name)).unwrap();
    };
    let mut h = harness(pdf(&["Gold", "Navy", "Silver"]));
    assert!(h.execute("prepress.ink_manager"));
    h.run_steps(3);
    shot(&mut h, "1-spot-inks.png");
    choose(&mut h, "Navy", "Convert to process colour");
    choose(&mut h, "Gold", "Print as Black");
    shot(&mut h, "2-choices-made.png");
    let mut h = harness(pdf(&["Gold", "Navy"]));
    assert!(h.execute("prepress.ink_manager"));
    h.run_steps(3);
    choose(&mut h, "Gold", "Print as Navy");
    choose(&mut h, "Navy", "Print as Gold");
    shot(&mut h, "3-loop-refused.png");
    let long = "Pantone \u{30a4}\u{30f3}\u{30af}\u{306e}\u{3068}\u{3066}\u{3082}\u{9577}\u{3044}\u{540d}\u{524d} \u{0645}\u{062f}\u{0627}\u{062f} \u{0430}\u{0437}\u{0431}\u{0443}\u{043a}\u{0430} 123456789 123456789 123456789 123456789";
    let many: Vec<String> = (0..60).map(|i| if i == 0 { long.to_owned() } else { format!("Spot {i}") }).collect();
    let refs: Vec<&str> = many.iter().map(String::as_str).collect();
    let mut h = harness(pdf(&refs));
    assert!(h.execute("prepress.ink_manager"));
    h.run_steps(3);
    shot(&mut h, "4-many-long-names.png");
    let mut h = harness(pdf(&[]));
    assert!(h.execute("prepress.ink_manager"));
    h.run_steps(3);
    shot(&mut h, "5-no-spot-inks.png");
}
