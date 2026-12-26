//! Print production ▸ Ink Manager: the dialog lists the inks, applies the choices as one undoable
//! edit, changes nothing on Cancel, and follows the active document.

use crate::support::{self, AppHarness as _};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::PdfCraftApp;

fn pdf_name(n: &str) -> String {
    n.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("#{b:02X}") }).collect()
}

fn pdf(spots: &[&str]) -> Vec<u8> {
    let spaces: String = spots.iter().enumerate().map(|(i, n)| format!("/S{i} [/Separation /{} /DeviceCMYK 5 0 R] ", pdf_name(n))).collect();
    let content: String = (0..spots.len()).map(|i| format!("/S{i} cs 1 scn {} 0 40 40 re f ", i * 50)).collect();
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 400 200] >>".to_owned(),
        format!("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /ColorSpace << {spaces}>> >> >>"),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 0 1 0] /N 1 >>".to_owned(),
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
    h.get_by_label(&format!("What to do with {ink}")).click();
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
