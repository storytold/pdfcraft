// Portions adapted from pdfcer-gui (https://github.com/KenM76/pdfcer-gui, commit 5dc7184dcf). Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.

//! The Layers panel's Delete Layer, Delete Layer and Its Content, and Merge Layers commands.

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use pdfcraft_ui_egui::PdfCraftApp;

use super::layer_actions::{build, harness_with, objects as fixture_objects};

const ORDER: &str = "/Order [5 0 R 6 0 R]";

/// The shared fixture without the two actions that name a layer: a layer an action shows or hides is not deleted.
fn objects(order: &str) -> Vec<String> {
    let mut objs = fixture_objects(order);
    for obj in &mut objs {
        if let Some(at) = obj.find(" /A << /S /SetOCGState") {
            let end = obj[at..].find(" >>").map_or(obj.len(), |n| at + n + " >>".len());
            obj.replace_range(at..end, "");
        }
    }
    objs
}
const KEEP: &str = "Delete Layer, Keep Its Content";
const CONTENT: &str = "Delete Layer and Its Content…";
const MERGE: &str = "Merge Layers…";

fn panel(app: &mut PdfCraftApp) {
    app.set_option(&egui::Context::default(), "panel", "layers").unwrap();
}

fn harness_of(objs: &[String]) -> Harness<'static, PdfCraftApp> {
    harness_with(build(objs), panel)
}

fn harness() -> Harness<'static, PdfCraftApp> {
    harness_of(&objects(ORDER))
}

fn doc_id(h: &Harness<'static, PdfCraftApp>) -> pdfcraft_engine::DocId {
    h.state().views[0].id
}

fn names(h: &Harness<'static, PdfCraftApp>) -> Vec<String> {
    h.state().session.get(doc_id(h)).unwrap().info.layers.iter().map(|l| l.name.clone()).collect()
}

fn undo_label(h: &Harness<'static, PdfCraftApp>) -> Option<String> {
    h.state().session.get(doc_id(h)).unwrap().can_undo().map(str::to_owned)
}

fn undo(h: &mut Harness<'static, PdfCraftApp>) {
    h.state_mut().undo(&egui::Context::default());
    h.run_steps(2);
}

fn redo(h: &mut Harness<'static, PdfCraftApp>) {
    h.state_mut().redo(&egui::Context::default());
    h.run_steps(2);
}

/// The row's context menu entry `entry`, clicked.
fn from_row_menu(h: &mut Harness<'static, PdfCraftApp>, row: &str, entry: &str) {
    h.get_by_role_and_label(Role::TreeItem, row).click_secondary();
    h.run_steps(2);
    h.get_by_role(Role::Menu).get_by_label(entry).click();
    h.run_steps(3);
}

/// Whether the saved file still draws the red band of layer Red as paint.
fn red_paints(h: &Harness<'static, PdfCraftApp>) -> bool {
    let bytes = h.state().session.save_bytes(doc_id(h)).unwrap().to_vec();
    let doc = pdfcraft_cos::Document::open(std::sync::Arc::new(bytes)).unwrap();
    let object = doc.get(pdfcraft_cos::ObjRef { num: 4, generation: 0 });
    let pdfcraft_cos::Object::Stream(s) = &*object else { return false };
    String::from_utf8_lossy(&s.decoded().unwrap()).contains("20 300 260 40 re f")
}

#[test]
fn delete_keeping_the_content_is_one_undo_step_and_asks_nothing() {
    let mut h = harness();
    from_row_menu(&mut h, "Red", KEEP);
    assert_eq!(names(&h), ["Green"]);
    assert!(red_paints(&h), "what the layer drew stays on the page");
    assert_eq!(undo_label(&h).as_deref(), Some("Delete layer"));
    undo(&mut h);
    assert_eq!(names(&h), ["Red", "Green"]);
    assert_eq!(undo_label(&h), None, "one undo step");
    redo(&mut h);
    assert_eq!(names(&h), ["Green"]);
}

#[test]
fn delete_with_its_content_asks_first_and_cancel_changes_nothing() {
    let mut h = harness();
    from_row_menu(&mut h, "Red", CONTENT);
    h.get_by_label_contains("everything on it");
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert_eq!(names(&h), ["Red", "Green"]);
    assert_eq!(undo_label(&h), None);
    // Escape cancels too.
    from_row_menu(&mut h, "Red", CONTENT);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(names(&h), ["Red", "Green"]);
    from_row_menu(&mut h, "Red", CONTENT);
    h.get_by_label("Delete Layer and Content").click();
    h.run_steps(4);
    assert_eq!(names(&h), ["Green"]);
    assert!(!red_paints(&h), "the drawing went with the layer");
    undo(&mut h);
    assert_eq!(names(&h), ["Red", "Green"]);
    assert!(red_paints(&h), "one undo brings back the layer and its drawing");
    assert_eq!(undo_label(&h), None);
}

#[test]
fn deleted_layers_stay_deleted_after_save_and_reopen() {
    let mut h = harness();
    from_row_menu(&mut h, "Green", KEEP);
    let bytes = h.state().session.save_bytes(doc_id(&h)).unwrap().to_vec();
    h.state_mut().open_bytes(&egui::Context::default(), "again.pdf", None, bytes).unwrap();
    h.run_steps(3);
    let reopened = h.state().views.last().unwrap().id;
    let layers: Vec<String> = h.state().session.get(reopened).unwrap().info.layers.iter().map(|l| l.name.clone()).collect();
    assert_eq!(layers, ["Red"]);
}

#[test]
fn a_locked_layer_is_confirmed_even_when_its_content_stays() {
    let mut objs = objects(ORDER);
    objs[0] = objs[0].replace("/OFF [6 0 R]", "/OFF [6 0 R] /Locked [5 0 R]");
    let mut h = harness_of(&objs);
    from_row_menu(&mut h, "Red", KEEP);
    h.get_by_label_contains("The layer is locked.");
    assert_eq!(names(&h), ["Red", "Green"]);
    h.get_by_label("Delete Layer").click();
    h.run_steps(4);
    assert_eq!(names(&h), ["Green"]);
}

#[test]
fn a_layer_nested_under_another_can_be_deleted_and_the_rest_stays_listed() {
    let mut h = harness_of(&objects("/Order [5 0 R [6 0 R]]"));
    from_row_menu(&mut h, "Red", KEEP);
    assert_eq!(names(&h), ["Green"]);
    let doc = h.state().session.get(doc_id(&h)).unwrap();
    assert_eq!(doc.info.layer_order.len(), 1, "Green is still listed");
    h.get_by_role_and_label(Role::TreeItem, "Green");
}

#[test]
fn merge_picks_the_layers_and_the_one_that_survives() {
    let mut h = harness();
    from_row_menu(&mut h, "Green", MERGE);
    // Nothing is ticked: merging is off, and says why.
    assert!(h.get_by_label("Merge").accesskit_node().is_disabled());
    h.get_by_label("Tick at least one other layer to merge into the kept one.");
    // Green is the one kept (the row the menu was opened on), so ticking Red merges Red into it.
    h.get_by_role_and_label(Role::CheckBox, "Red").click();
    h.run_steps(2);
    assert!(!h.get_by_label("Merge").accesskit_node().is_disabled());
    h.get_by_label("Merge").click();
    h.run_steps(4);
    assert_eq!(names(&h), ["Green"], "the kept layer survives and Red is gone");
    assert_eq!(undo_label(&h).as_deref(), Some("Merge layers"));
    undo(&mut h);
    assert_eq!(names(&h), ["Red", "Green"]);
    assert_eq!(undo_label(&h), None, "one undo step");
    redo(&mut h);
    assert_eq!(names(&h), ["Green"]);
}

#[test]
fn merge_cancel_and_the_kept_layers_own_box_change_nothing() {
    let mut h = harness();
    from_row_menu(&mut h, "Red", MERGE);
    // Ticking only the layer kept merges nothing.
    h.get_by_role_and_label(Role::CheckBox, "Red").click();
    h.run_steps(2);
    assert!(h.get_by_label("Merge").accesskit_node().is_disabled());
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert_eq!(names(&h), ["Red", "Green"]);
    assert_eq!(undo_label(&h), None);
}

#[test]
fn merging_and_deleting_wait_for_what_they_need() {
    // One layer: it can be deleted, but there is nothing to merge it with.
    let mut objs = objects(ORDER);
    objs[0] = objs[0]
        .replace("/OCGs [5 0 R 6 0 R]", "/OCGs [5 0 R]")
        .replace("/Order [5 0 R 6 0 R]", "/Order [5 0 R]")
        .replace("/OFF [6 0 R] /RBGroups [[5 0 R 6 0 R]]", "");
    let mut h = harness_of(&objs);
    h.get_by_role_and_label(Role::TreeItem, "Red").click_secondary();
    h.run_steps(2);
    let menu = h.get_by_role(Role::Menu);
    assert!(menu.get_by_label(MERGE).accesskit_node().is_disabled());
    assert!(!menu.get_by_label(KEEP).accesskit_node().is_disabled());
}

#[test]
fn a_document_that_does_not_allow_changes_offers_neither() {
    let objs = objects(ORDER);
    let mut doc = pdfcraft_cos::Document::open(std::sync::Arc::new(build(&objs))).unwrap();
    doc.set_encryption(&pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes256,
        user_password: "",
        owner_password: "owner",
        permissions: 0b0100,
        encrypt_metadata: true,
        seed: [5; 32],
    })
    .unwrap();
    let bytes = pdfcraft_cos::write_full(&doc, &Default::default()).unwrap();
    let mut h = harness_with(bytes, panel);
    h.get_by_role_and_label(Role::TreeItem, "Red").click_secondary();
    h.run_steps(2);
    let menu = h.get_by_role(Role::Menu);
    for entry in [KEEP, CONTENT, MERGE] {
        assert!(menu.get_by_label(entry).accesskit_node().is_disabled(), "{entry}");
    }
}

#[test]
fn a_delete_the_engine_refuses_shows_its_reason_and_changes_nothing() {
    let mut objs = objects(ORDER);
    // A visibility rule over both layers: deleting either alone would change what it means.
    objs.push("<< /Type /OCMD /OCGs [5 0 R 6 0 R] >>".into());
    objs[2] = objs[2].replace("/G 6 0 R >>", "/G 6 0 R /M 9 0 R >>");
    let mut h = harness_of(&objs);
    from_row_menu(&mut h, "Red", KEEP);
    let notice = crate::support::shown_notice(&h).expect("the refusal is shown");
    assert!(notice.contains("Delete layer failed"), "{notice}");
    assert_eq!(names(&h), ["Red", "Green"]);
    assert_eq!(undo_label(&h), None);
}

#[test]
fn the_merge_dialog_is_modal_and_opening_another_document_waits_until_it_is_closed() {
    let mut h = harness();
    from_row_menu(&mut h, "Red", MERGE);
    h.get_by_role_and_label(Role::CheckBox, "Green").click();
    h.run_steps(2);
    let path = std::env::temp_dir().join(format!("pdfcraft-merge-modal-{}.pdf", std::process::id()));
    std::fs::write(&path, build(&objects(ORDER))).unwrap();
    h.state_mut().open_path(path.to_str().unwrap());
    // Long enough for the background open to finish: it still waits for the dialog.
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(25));
        h.run_steps(1);
    }
    h.get_by_role_and_label(Role::CheckBox, "Green");
    assert_eq!(h.state().views.len(), 1, "the second document is held while the dialog is up");
    let first = h.state().views[0].id;
    assert_eq!(h.state().session.get(first).unwrap().info.layers.len(), 2);
    assert_eq!(h.state().session.get(first).unwrap().can_undo(), None);
    h.get_by_label("Cancel").click();
    crate::support::wait_until(&mut h, "the held document", |app| app.views.len() == 2);
    assert!(h.query_by_role_and_label(Role::CheckBox, "Green").is_none(), "Cancel closed the dialog");
    let _ = std::fs::remove_file(&path);
    assert_eq!(h.state().session.get(first).unwrap().info.layers.len(), 2, "cancelled: nothing merged");
}

/// Page content that draws on the layer Red, an annotation with an appearance on Red and another on no layer.
fn mixed_appearance_objects() -> Vec<String> {
    let mut objs = objects(ORDER);
    objs[2] = objs[2].replace("/Annots [7 0 R 8 0 R]", "/Annots [7 0 R 8 0 R 9 0 R]");
    let form = |extra: &str| {
        let body = "0 0 5 5 re f";
        format!("<< /Type /XObject /Subtype /Form /BBox [0 0 9 9] {extra} /Length {} >>\nstream\n{body}\nendstream", body.len())
    };
    objs.push("<< /Type /Annot /Subtype /Square /Rect [0 0 9 9] /P 3 0 R /AP << /N 10 0 R /R 11 0 R >> >>".into());
    objs.push(form("/OC 5 0 R"));
    objs.push(form(""));
    objs
}

#[test]
fn deleting_with_content_shows_why_an_annotation_on_and_off_the_layer_stops_it() {
    let mut h = harness_of(&mixed_appearance_objects());
    from_row_menu(&mut h, "Red", CONTENT);
    h.get_by_label("Delete Layer and Content").click();
    h.run_steps(4);
    let notice = crate::support::shown_notice(&h).expect("the refusal is shown");
    assert!(notice.contains("has an appearance on the layer and another that is not"), "{notice}");
    assert_eq!(names(&h), ["Red", "Green"]);
    assert_eq!(undo_label(&h), None);
    // Keeping the content takes nothing off the annotation, so that one goes through.
    from_row_menu(&mut h, "Red", KEEP);
    assert_eq!(names(&h), ["Green"]);
}

/// One layer, drawn on by a page that names it as object 5 generation 0 while the catalog lists it as `5 1 R`: the
/// file's xref says generation 0 and the object's header 1, and the reader accepts both.
fn layer_under_two_generations() -> Vec<u8> {
    let content = "/OC /L1 BDC 0 0 9 9 re f EMC";
    let objs = [
        (1, 0, "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 1 R] /D << /Order [5 1 R] >> >> >>".to_string()),
        (2, 0, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        (3, 0, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 99 99] /Contents 4 0 R /Resources << /Properties << /L1 5 0 R >> >> >>".to_string()),
        (4, 0, format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len())),
        (5, 1, "<< /Type /OCG /Name (One) >>".to_string()),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (num, generation, body) in &objs {
        offsets.push(out.len());
        out.extend_from_slice(format!("{num} {generation} obj\n{body}\nendobj\n").as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

#[test]
fn deleting_shows_why_a_layer_named_under_a_second_generation_stops_it() {
    let mut h = harness_with(layer_under_two_generations(), panel);
    assert_eq!(names(&h), ["One"]);
    from_row_menu(&mut h, "One", KEEP);
    let notice = crate::support::shown_notice(&h).expect("the refusal is shown");
    assert!(notice.contains("under two generations"), "{notice}");
    assert_eq!(names(&h), ["One"]);
    assert_eq!(undo_label(&h), None);
    from_row_menu(&mut h, "One", CONTENT);
    h.get_by_label("Delete Layer and Content").click();
    h.run_steps(4);
    let notice = crate::support::shown_notice(&h).expect("the refusal is shown");
    assert!(notice.contains("under two generations"), "{notice}");
    assert_eq!(names(&h), ["One"]);
    assert_eq!(undo_label(&h), None);
}

#[test]
fn the_commands_act_on_the_selected_layer_without_the_mouse_menu() {
    let mut h = harness();
    // Nothing selected yet: the command asks for a layer and changes nothing.
    crate::support::fire_menu(&mut h, "layers.delete_keep");
    h.run_steps(2);
    assert_eq!(names(&h), ["Red", "Green"]);
    h.get_by_role_and_label(Role::TreeItem, "Red").click();
    h.run_steps(3);
    crate::support::fire_menu(&mut h, "layers.merge");
    h.run_steps(3);
    h.get_by_label("Tick at least one other layer to merge into the kept one.");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(names(&h), ["Red", "Green"]);
    crate::support::fire_menu(&mut h, "layers.delete_keep");
    h.run_steps(3);
    assert_eq!(names(&h), ["Green"]);
}

fn with_permissions(permissions: i32) -> Harness<'static, PdfCraftApp> {
    let mut doc = pdfcraft_cos::Document::open(std::sync::Arc::new(build(&objects(ORDER)))).unwrap();
    doc.set_encryption(&pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes256,
        user_password: "",
        owner_password: "owner",
        permissions,
        encrypt_metadata: true,
        seed: [5; 32],
    })
    .unwrap();
    harness_with(pdfcraft_cos::write_full(&doc, &Default::default()).unwrap(), panel)
}

#[test]
fn a_document_that_allows_changes_but_not_comments_offers_neither_in_either_menu() {
    // Changes allowed (bit 4), comments not (bit 6): the engine refuses a delete or merge.
    let mut h = with_permissions(0b1100);
    h.get_by_role_and_label(Role::TreeItem, "Red").click_secondary();
    h.run_steps(2);
    let menu = h.get_by_role(Role::Menu);
    for entry in [KEEP, CONTENT, MERGE] {
        assert!(menu.get_by_label(entry).accesskit_node().is_disabled(), "{entry} in the row menu");
    }
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    h.get_by_label(craft::ui::docking::DockWords::default().panel_menu.as_str()).click();
    h.run_steps(2);
    for entry in [KEEP, CONTENT, MERGE] {
        assert!(h.get_by_label(entry).accesskit_node().is_disabled(), "{entry} in the panel menu");
    }
}

#[test]
fn the_panel_menu_disables_merge_with_one_layer() {
    let mut objs = objects(ORDER);
    objs[0] = objs[0]
        .replace("/OCGs [5 0 R 6 0 R]", "/OCGs [5 0 R]")
        .replace("/Order [5 0 R 6 0 R]", "/Order [5 0 R]")
        .replace("/OFF [6 0 R] /RBGroups [[5 0 R 6 0 R]]", "");
    let mut h = harness_of(&objs);
    h.get_by_label(craft::ui::docking::DockWords::default().panel_menu.as_str()).click();
    h.run_steps(2);
    assert!(h.get_by_label(MERGE).accesskit_node().is_disabled());
    assert!(!h.get_by_label(KEEP).accesskit_node().is_disabled());
}
