//! An attachment's row in the Attachments panel answers a double-click and a right-click, as
//! in Acrobat (#3466), while its buttons keep taking their own clicks.

use std::path::Path;
use std::sync::Arc;

use craft::host::{Picked, ScriptedFiles};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::PdfCraftApp;

/// A one-page PDF with no embedded files, to attach to.
const INNER: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >> endobj
trailer << /Root 1 0 R >>
%%EOF";

/// A one-page PDF with two embedded files: `inner.pdf` (a PDF) and `notes.txt`.
fn attachments_pdf() -> Vec<u8> {
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles << /Names [(inner.pdf) 5 0 R (notes.txt) 7 0 R] >> >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << >> >>".to_vec(),
        [format!("<< /Type /EmbeddedFile /Length {} >>\nstream\n", INNER.len()).as_bytes(), INNER, b"\nendstream"].concat(),
        b"<< /Type /Filespec /F (inner.pdf) /UF (inner.pdf) /EF << /F 4 0 R >> >>".to_vec(),
        b"<< /Type /EmbeddedFile /Length 11 >>\nstream\nhello notes\nendstream".to_vec(),
        b"<< /Type /Filespec /F (notes.txt) /UF (notes.txt) /Desc (Original) /EF << /F 6 0 R >> >>".to_vec(),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

/// The app with [`attachments_pdf`] open and the Attachments panel showing, at 60 frames a
/// second so two clicks a frame apart make a double-click.
fn harness() -> Harness<'static, PdfCraftApp> {
    harness_with_pdf(attachments_pdf())
}

fn harness_with_pdf(pdf: Vec<u8>) -> Harness<'static, PdfCraftApp> {
    harness_answering(pdf, Arc::new(ScriptedFiles::new()))
}

/// [`harness_with_pdf`] whose file picks `files` answers.
fn harness_answering(pdf: Vec<u8>, files: Arc<ScriptedFiles>) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_step_dt(1.0 / 60.0).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::support::test_app(crate::support::host_with_files(files));
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "doc.pdf", None, pdf).unwrap();
            app.set_option(&egui::Context::default(), "panel", "attachments").unwrap();
            app
        }
    });
    h.run_steps(4);
    h
}

#[test]
fn submitting_blank_removes_an_existing_whitespace_description() {
    let mut pdf = attachments_pdf();
    let desc = pdf.windows(b"(Original)".len()).position(|window| window == b"(Original)").unwrap();
    pdf[desc..desc + b"(Original)".len()].copy_from_slice(b"(        )");
    let mut h = harness_with_pdf(pdf);
    let doc_id = h.state().views[0].id;
    assert!(h.state().session.get(doc_id).unwrap().info.attachments.iter().find(|a| a.name == "notes.txt").unwrap().has_description);
    right_click(&mut h, "notes.txt");
    h.get_by_role(egui::accesskit::Role::Menu).get_by_label("Edit description").click();
    h.run_steps(2);
    h.get_by_label("OK").click();
    h.run_steps(3);
    let doc = h.state().session.get(doc_id).unwrap();
    let attachment = doc.info.attachments.iter().find(|a| a.name == "notes.txt").unwrap();
    assert!(!attachment.has_description);
    assert!(doc.dirty);
}

#[test]
fn submitting_blank_leaves_an_absent_description_untouched() {
    let mut h = harness();
    right_click(&mut h, "inner.pdf");
    h.get_by_role(egui::accesskit::Role::Menu).get_by_label("Edit description").click();
    h.run_steps(2);
    h.get_by_label("OK").click();
    h.run_steps(3);
    let doc = h.state().session.get(h.state().views[0].id).unwrap();
    let attachment = doc.info.attachments.iter().find(|a| a.name == "inner.pdf").unwrap();
    assert!(!attachment.has_description);
    assert!(!doc.dirty);
    assert_eq!(doc.can_undo(), None);
}

/// Two pointer clicks a frame apart on `label` (an accessibility click is never a double-click).
fn double_click(h: &mut Harness<'static, PdfCraftApp>, label: &str) {
    let at = row_name(h, label);
    h.hover_at(at);
    h.run_steps(1);
    for _ in 0..2 {
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
        h.run_steps(1);
    }
    h.run_steps(3);
}

fn right_click(h: &mut Harness<'static, PdfCraftApp>, label: &str) {
    let at = row_name(h, label);
    h.hover_at(at);
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed: true, modifiers: Default::default() });
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed: false, modifiers: Default::default() });
    h.run_steps(2);
}

/// A row event of the Attachments list becomes an attachment action: a double click saves a file that
/// is not a PDF and opens one that is; the row menu offers Open only for the PDF, and its Save, Open and
/// Delete act on the row it was opened on.
#[test]
fn attachment_rows_turn_their_events_into_attachment_actions() {
    let saved = Path::new("out/saved notes.txt");
    let from_menu = Path::new("out/from menu.pdf");
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![saved.to_path_buf()]), Picked::Paths(vec![from_menu.to_path_buf()])]));
    let mut h = harness_answering(attachments_pdf(), files.clone());
    assert_eq!(h.state().views.len(), 1);
    double_click(&mut h, "notes.txt");
    assert_eq!(files.file(saved).as_deref(), Some(&b"hello notes"[..]), "PdfCraft opens only PDFs, so it saves the rest");
    assert_eq!(h.state().views.len(), 1, "nothing opens");
    double_click(&mut h, "inner.pdf");
    assert_eq!(h.state().views.len(), 2, "the attached PDF opens in a tab of its own");
    // Opening the same attachment again selects its existing tab. Close it and keep a different
    // document open so the menu action must create a third tab.
    h.state_mut().close_tab(1);
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, "other.pdf", None, include_bytes!("../data/form.pdf").to_vec()).unwrap();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Tab, "doc.pdf").click();
    h.run_steps(3);
    // The menu of a text file has no Open; the PDF's has.
    right_click(&mut h, "notes.txt");
    assert!(h.get_by_role(egui::accesskit::Role::Menu).query_by_label("Open in a new tab").is_none(), "no Open for notes.txt");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    right_click(&mut h, "inner.pdf");
    h.get_by_role(egui::accesskit::Role::Menu).get_by_label("Open in a new tab");
    h.get_by_role(egui::accesskit::Role::Menu).get_by_label("Save attachment…").click();
    h.run_steps(3);
    assert_eq!(files.file(from_menu).as_deref(), Some(INNER), "Save from inner.pdf's menu");
    right_click(&mut h, "inner.pdf");
    h.get_by_role(egui::accesskit::Role::Menu).get_by_label("Open in a new tab").click();
    h.run_steps(3);
    assert_eq!(h.state().views.len(), 3, "Open from the menu");
    h.get_by_role_and_label(egui::accesskit::Role::Tab, "doc.pdf").click();
    h.run_steps(3);
    // Delete from inner.pdf's menu leaves notes.txt.
    right_click(&mut h, "inner.pdf");
    h.get_by_role(egui::accesskit::Role::Menu).get_by_label("Delete attachment").click();
    h.run_steps(3);
    let s = h.state();
    let doc = s.session.get(s.views[0].id).unwrap();
    assert_eq!(doc.info.attachments.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["notes.txt"], "Delete from the menu");
    assert!(doc.can_undo().is_some_and(|l| l.starts_with("Delete attachment")), "as one undoable edit");
}

#[test]
fn a_numbered_pdf_attachment_opens_its_own_pages() {
    let mut session = pdfcraft_engine::Session::new();
    let parent = session.create_blank(200.0, 300.0, 1).unwrap();
    let id = session.open("doc.pdf", None, parent, None).unwrap();
    let original = "plan.v1.PdF";
    let taken = "plan.v1 (2).PdF";
    for (name, pages) in [(original, 1), (taken, 3), (original, 2)] {
        let bytes = Arc::unwrap_or_clone(session.create_blank(240.0, 320.0, pages).unwrap());
        let mime = pdfcraft_engine::mime_for_name(name).map(str::to_owned);
        session.apply(id, pdfcraft_engine::Edit::AddAttachment { name: name.into(), bytes, description: None, mime }).unwrap();
    }

    let mut h = harness_with_pdf(Arc::unwrap_or_clone(session.save_bytes(id).unwrap()));
    let app = h.state();
    let rows = &app.session.get(app.views[0].id).unwrap().info.attachments;
    assert!(rows.iter().any(|a| a.name == taken), "the existing numbered attachment keeps its name");
    let numbered = rows.iter().find(|a| a.name != original && a.name != taken).unwrap().name.clone();
    double_click(&mut h, &numbered);
    let app = h.state();
    assert_eq!(app.views.len(), 2, "double-click opens the numbered PDF instead of offering to save it");
    assert_eq!(app.session.get(app.views[1].id).unwrap().info.pages.len(), 2, "the second PDF, not the first or the occupied name");
    assert!(numbered.ends_with(".PdF"), "the extension keeps its spelling");

    h.get_by_role_and_label(egui::accesskit::Role::Tab, "doc.pdf").click();
    h.run_steps(3);
    double_click(&mut h, original);
    let app = h.state();
    assert_eq!(app.views.len(), 3);
    assert_eq!(app.session.get(app.views[2].id).unwrap().info.pages.len(), 1, "the original PDF still opens separately");
}

#[test]
fn the_description_can_be_edited_from_the_row_menu() {
    let mut h = harness();
    right_click(&mut h, "notes.txt");
    h.get_by_role(egui::accesskit::Role::Menu).get_by_label("Edit description").click();
    h.run_steps(2);
    let description = h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Description");
    description.click();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    description.type_text("Edited in the panel");
    h.get_by_label("OK").click();
    h.run_steps(3);
    let state = h.state();
    let doc = state.session.get(state.views[0].id).unwrap();
    let attachment = doc.info.attachments.iter().find(|a| a.name == "notes.txt").unwrap();
    assert_eq!(attachment.description.as_deref(), Some("Edited in the panel"));
    assert!(doc.can_undo().is_some_and(|label| label == "Edit attachment description"));
}

#[test]
fn keeping_the_attachment_description_does_not_create_an_edit() {
    let mut h = harness();
    right_click(&mut h, "notes.txt");
    h.get_by_role(egui::accesskit::Role::Menu).get_by_label("Edit description").click();
    h.run_steps(2);
    h.get_by_label("OK").click();
    h.run_steps(3);
    let state = h.state();
    let doc = state.session.get(state.views[0].id).unwrap();
    assert_eq!(doc.info.attachments.iter().find(|a| a.name == "notes.txt").unwrap().description.as_deref(), Some("Original"));
    assert!(!doc.dirty, "confirming the unchanged description does not dirty the document");
    assert_eq!(doc.can_undo(), None, "confirming the unchanged description does not add undo history");
}

#[test]
fn editing_the_document_while_description_dialog_is_open_discards_its_stale_draft() {
    let mut h = harness();
    right_click(&mut h, "notes.txt");
    h.get_by_role(egui::accesskit::Role::Menu).get_by_label("Edit description").click();
    h.run_steps(2);
    assert!(h.state_mut().apply_edit(
        &egui::Context::default(),
        pdfcraft_engine::Edit::EditAttachmentDescription { key: "notes.txt".into(), raw_key: None, description: Some("Changed elsewhere".into()) }
    ));
    h.get_by_label("OK").click();
    h.run_steps(3);
    let state = h.state();
    let doc = state.session.get(state.views[0].id).unwrap();
    assert_eq!(doc.info.attachments.iter().find(|a| a.name == "notes.txt").unwrap().description.as_deref(), Some("Changed elsewhere"));
    assert_eq!(doc.can_undo(), Some("Edit attachment description"));
}

#[test]
fn same_decoded_key_attachments_save_describe_and_delete_independently_in_the_panel() {
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles << /Names [(A) 5 0 R <FEFF0041> 7 0 R] >> >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << >> >>".to_vec(),
        b"<< /Type /EmbeddedFile /Length 5 >>\nstream\nfirst\nendstream".to_vec(),
        b"<< /Type /Filespec /F (first.txt) /UF (first.txt) /Desc (First desc) /EF << /F 4 0 R >> >>".to_vec(),
        b"<< /Type /EmbeddedFile /Length 6 >>\nstream\nsecond\nendstream".to_vec(),
        b"<< /Type /Filespec /F (second.txt) /UF (second.txt) /Desc (Second desc) /EF << /F 6 0 R >> >>".to_vec(),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        pdf.extend_from_slice(o);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());

    let saved = Path::new("out/second.txt");
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![saved.to_path_buf()])]));
    let mut h = harness_answering(pdf, files.clone());

    // Saving second.txt writes the <FEFF0041> payload, not (A)'s.
    right_click(&mut h, "second.txt");
    h.get_by_role(egui::accesskit::Role::Menu).get_by_label("Save attachment…").click();
    h.run_steps(3);
    assert_eq!(files.file(saved).as_deref(), Some(&b"second"[..]));

    // Editing second.txt's description to match first.txt's still commits and leaves first.txt untouched.
    right_click(&mut h, "second.txt");
    h.get_by_role(egui::accesskit::Role::Menu).get_by_label("Edit description").click();
    h.run_steps(2);
    let description = h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Description");
    description.click();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    description.type_text("First desc");
    h.get_by_label("OK").click();
    h.run_steps(3);
    {
        let state = h.state();
        let doc = state.session.get(state.views[0].id).unwrap();
        assert_eq!(doc.info.attachments[0].description.as_deref(), Some("First desc"));
        assert_eq!(doc.info.attachments[1].description.as_deref(), Some("First desc"));
    }

    // Deleting second.txt removes only <FEFF0041>, leaving first.txt intact.
    right_click(&mut h, "second.txt");
    h.get_by_role(egui::accesskit::Role::Menu).get_by_label("Delete attachment").click();
    h.run_steps(3);
    let state = h.state();
    let doc = state.session.get(state.views[0].id).unwrap();
    let names: Vec<_> = doc.info.attachments.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["first.txt"]);

    // A malformed non-string name-tree key paired with () does not offer Edit/Delete in the panel.
    let malformed_objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles << /Names [() 5 0 R null 7 0 R] >> >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << >> >>".to_vec(),
        b"<< /Type /EmbeddedFile /Length 5 >>\nstream\nempty\nendstream".to_vec(),
        b"<< /Type /Filespec /F (empty.txt) /UF (empty.txt) /EF << /F 4 0 R >> >>".to_vec(),
        b"<< /Type /EmbeddedFile /Length 6 >>\nstream\nnonkey\nendstream".to_vec(),
        b"<< /Type /Filespec /F (nonkey.txt) /UF (nonkey.txt) /EF << /F 6 0 R >> >>".to_vec(),
    ];
    let mut malformed = b"%PDF-1.7\n".to_vec();
    let mut moffsets = Vec::new();
    for (i, o) in malformed_objs.iter().enumerate() {
        moffsets.push(malformed.len());
        malformed.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        malformed.extend_from_slice(o);
        malformed.extend_from_slice(b"\nendobj\n");
    }
    let mxref = malformed.len();
    malformed.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", malformed_objs.len() + 1).as_bytes());
    for o in moffsets {
        malformed.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    malformed.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{mxref}\n%%EOF\n", malformed_objs.len() + 1).as_bytes());
    let mut mh = harness_with_pdf(malformed);
    right_click(&mut mh, "nonkey.txt");
    let menu = mh.get_by_role(egui::accesskit::Role::Menu);
    assert!(menu.query_by_label("Edit description").is_none());
    assert!(menu.query_by_label("Delete attachment").is_none());
}

#[test]
fn deleting_file_attachment_annotation_does_not_reuse_its_tab_for_the_next_annotation() {
    let session = pdfcraft_engine::Session::new();
    let one_page = Arc::unwrap_or_clone(session.create_blank(200.0, 200.0, 1).unwrap());
    let two_pages = Arc::unwrap_or_clone(session.create_blank(200.0, 200.0, 2).unwrap());
    let stream = |data: &[u8]| [format!("<< /Type /EmbeddedFile /Length {} >>\nstream\n", data.len()).as_bytes(), data, b"\nendstream"].concat();
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [7 0 R] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [8 0 R] >>".to_vec(),
        stream(&one_page),
        stream(&two_pages),
        b"<< /Type /Annot /Subtype /FileAttachment /Rect [10 10 30 30] /FS << /Type /Filespec /F (first.pdf) /UF (first.pdf) /EF << /F 5 0 R >> >> >>".to_vec(),
        b"<< /Type /Annot /Subtype /FileAttachment /Rect [40 10 60 30] /FS << /Type /Filespec /F (second.pdf) /UF (second.pdf) /EF << /F 6 0 R >> >> >>".to_vec(),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        pdf.extend_from_slice(o);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());

    let mut h = harness_with_pdf(pdf);
    let parent_id = h.state().views[0].id;
    let ctx = h.ctx.clone();

    // Open first.pdf (annotation page 0, index 0).
    h.state_mut().attachment_action(&ctx, parent_id, 0, true);
    h.run_steps(2);
    assert_eq!(h.state().views.len(), 2);
    assert_eq!(h.state().active, Some(1));
    assert_eq!(h.state().session.get(h.state().views[1].id).unwrap().info.pages.len(), 1);

    // Return to parent and delete page 0 so second.pdf shifts from (page 1, index 0) to (page 0, index 0).
    h.state_mut().active = Some(0);
    assert!(h.state_mut().apply_edit(&ctx, pdfcraft_engine::Edit::DeletePages { pages: vec![0] }));
    h.run_steps(2);
    assert_eq!(h.state().session.get(parent_id).unwrap().info.attachments.len(), 1);
    assert_eq!(h.state().session.get(parent_id).unwrap().info.attachments[0].name, "second.pdf");

    // Opening second.pdf must open a new tab for second.pdf rather than selecting first.pdf's tab.
    h.state_mut().attachment_action(&ctx, parent_id, 0, true);
    h.run_steps(2);
    assert_eq!(h.state().views.len(), 3, "second.pdf must open its own tab instead of reusing first.pdf's tab");
    assert_eq!(h.state().active, Some(2));
    assert_eq!(h.state().session.get(h.state().views[2].id).unwrap().info.pages.len(), 2);

    // While the parent stays unchanged, opening second.pdf again still focuses its existing tab.
    h.state_mut().active = Some(0);
    h.state_mut().attachment_action(&ctx, parent_id, 0, true);
    h.run_steps(2);
    assert_eq!(h.state().views.len(), 3);
    assert_eq!(h.state().active, Some(2));
}

#[test]
fn attachment_tab_reuses_existing_tab_after_unrelated_parent_edits_but_not_after_replacement() {
    let session = pdfcraft_engine::Session::new();
    let doc_pdf = Arc::unwrap_or_clone(session.create_blank(200.0, 200.0, 1).unwrap());
    let note_pdf = Arc::unwrap_or_clone(session.create_blank(200.0, 200.0, 2).unwrap());
    let stream = |data: &[u8]| [format!("<< /Type /EmbeddedFile /Length {} >>\nstream\n", data.len()).as_bytes(), data, b"\nendstream"].concat();
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles << /Names [(doc.pdf) 5 0 R] >> >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [7 0 R] >>".to_vec(),
        stream(&doc_pdf),
        b"<< /Type /Filespec /F (doc.pdf) /UF (doc.pdf) /EF << /F 4 0 R >> >>".to_vec(),
        stream(&note_pdf),
        b"<< /Type /Annot /Subtype /FileAttachment /Rect [10 10 30 30] /FS << /Type /Filespec /F (note.pdf) /UF (note.pdf) /EF << /F 6 0 R >> >> >>"
            .to_vec(),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        pdf.extend_from_slice(o);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());

    let mut h = harness_with_pdf(pdf);
    let parent_id = h.state().views[0].id;
    let ctx = h.ctx.clone();

    // Open document attachment doc.pdf (index 0) and annotation attachment note.pdf (index 1).
    h.state_mut().attachment_action(&ctx, parent_id, 0, true);
    h.run_steps(2);
    assert_eq!(h.state().views.len(), 2);
    assert_eq!(h.state().active, Some(1));

    h.state_mut().active = Some(0);
    h.state_mut().attachment_action(&ctx, parent_id, 1, true);
    h.run_steps(2);
    assert_eq!(h.state().views.len(), 3);
    assert_eq!(h.state().active, Some(2));

    // Unrelated parent edits (Title, bookmark, attachment description) must preserve tab reuse
    // for both document and annotation attachments.
    h.state_mut().active = Some(0);
    assert!(h.state_mut().apply_edit(&ctx, pdfcraft_engine::Edit::SetInfo { key: "Title".into(), value: "Renamed Parent".into() }));
    assert!(h.state_mut().apply_edit(
        &ctx,
        pdfcraft_engine::Edit::AddBookmark { parent: vec![], index: 0, title: "Intro".into(), page: 0, left: None, top: None },
    ));
    assert!(h.state_mut().apply_edit(
        &ctx,
        pdfcraft_engine::Edit::EditAttachmentDescription {
            key: "doc.pdf".into(),
            raw_key: Some(b"doc.pdf".to_vec()),
            description: Some("Updated note".into()),
        },
    ));
    h.run_steps(2);

    h.state_mut().attachment_action(&ctx, parent_id, 0, true);
    h.run_steps(2);
    assert_eq!(h.state().views.len(), 3, "opening doc.pdf after unrelated parent edits must reuse tab 1");
    assert_eq!(h.state().active, Some(1));

    h.state_mut().active = Some(0);
    h.state_mut().attachment_action(&ctx, parent_id, 1, true);
    h.run_steps(2);
    assert_eq!(h.state().views.len(), 3, "opening note.pdf after unrelated parent edits must reuse tab 2");
    assert_eq!(h.state().active, Some(2));

    // Deleting doc.pdf and adding a new attachment under the same key must open a fresh tab,
    // even when the replacement carries identical bytes.
    h.state_mut().active = Some(0);
    assert!(h.state_mut().apply_edit(&ctx, pdfcraft_engine::Edit::DeleteAttachment { key: "doc.pdf".into(), raw_key: Some(b"doc.pdf".to_vec()) },));
    assert!(h.state_mut().apply_edit(
        &ctx,
        pdfcraft_engine::Edit::AddAttachment { name: "doc.pdf".into(), bytes: doc_pdf, description: None, mime: Some("application/pdf".into()) },
    ));
    h.run_steps(2);
    let replaced_idx = h.state().session.get(parent_id).unwrap().info.attachments.iter().position(|a| a.name == "doc.pdf").unwrap();
    h.state_mut().attachment_action(&ctx, parent_id, replaced_idx, true);
    h.run_steps(2);
    assert_eq!(h.state().views.len(), 4, "replaced doc.pdf key must open a new tab instead of reusing tab 1");
    assert_eq!(h.state().active, Some(3));
}

#[test]
fn duplicate_raw_key_attachments_refuse_delete_and_describe_in_the_panel() {
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles << /Names [(A) 5 0 R (A) 7 0 R] >> >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << >> >>".to_vec(),
        b"<< /Type /EmbeddedFile /Length 5 >>\nstream\nfirst\nendstream".to_vec(),
        b"<< /Type /Filespec /F (first.txt) /UF (first.txt) /Desc (First desc) /EF << /F 4 0 R >> >>".to_vec(),
        b"<< /Type /EmbeddedFile /Length 6 >>\nstream\nsecond\nendstream".to_vec(),
        b"<< /Type /Filespec /F (second.txt) /UF (second.txt) /Desc (Second desc) /EF << /F 6 0 R >> >>".to_vec(),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        pdf.extend_from_slice(o);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());

    let mut h = harness_with_pdf(pdf);
    right_click(&mut h, "second.txt");
    h.get_by_role(egui::accesskit::Role::Menu).get_by_label("Delete attachment").click();
    h.run_steps(3);
    {
        let doc = h.state().session.get(h.state().views[0].id).unwrap();
        assert_eq!(doc.info.attachments.len(), 2, "refused duplicate-key delete must keep both attachments");
        assert!(!doc.dirty);
    }

    right_click(&mut h, "second.txt");
    h.get_by_role(egui::accesskit::Role::Menu).get_by_label("Edit description").click();
    h.run_steps(2);
    let description = h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Description");
    description.click();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    description.type_text("Overwritten");
    h.get_by_label("OK").click();
    h.run_steps(3);
    let doc = h.state().session.get(h.state().views[0].id).unwrap();
    assert_eq!(doc.info.attachments[0].description.as_deref(), Some("First desc"));
    assert_eq!(doc.info.attachments[1].description.as_deref(), Some("Second desc"));
    assert!(!doc.dirty);
}

/// Where the attachment named `label` shows in the panel: the lowest text with that name, below
/// a tab of the same name once the attachment is open. The row's accessible name is its name
/// followed by its details.
fn row_name(h: &Harness<'static, PdfCraftApp>, label: &str) -> egui::Pos2 {
    let row = h.get_by(|node| {
        node.role() == egui::accesskit::Role::ListItem && node.label().is_some_and(|text| text.starts_with(label)) && !node.is_hidden()
    });
    let rect = row.rect();
    egui::pos2(rect.left() + rect.width() * 0.25, rect.center().y)
}
