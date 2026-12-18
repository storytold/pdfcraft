//! Compare files in the real shell (egui_kittest): the dialog, the Compare panel, marks and
//! the report.

use crate::support::AppHarness as _;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_engine::Session;
use pdfcraft_ui_egui::{PdfCraftApp, RightPanel};

#[test]
fn compare_two_versions() {
    let s = Session::new();
    let v1 = s.create_from_text("t", "Delivery within five days. Returns accepted.").unwrap().to_vec();
    let v2 = s.create_from_text("t", "Delivery within three days. Returns accepted for a week.").unwrap().to_vec();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "v1.pdf", None, v1.clone()).unwrap();
            app.open_bytes(&egui::Context::default(), "v2.pdf", None, v2.clone()).unwrap();
            app
        }
    });
    h.run_steps(4);
    assert!(h.execute("doc.compare"));
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Compare Files");
    h.get_by_label("Compare").click();
    h.run_steps(3);
    assert_eq!(crate::support::right(h.state()), Some(RightPanel::Compare));
    assert_eq!(crate::support::shown_notice(&h).as_deref(), Some("2 differences found"));
    h.get_by_label("2 Replaced");
    h.get_by_label_contains("\"five\" → \"three\"").click();
    h.run_steps(2);
    assert_eq!(h.state().compare.as_ref().unwrap().selected, Some(0));
    let id = h.state().active_ids().unwrap().1;
    let i = h.state().active_ids().unwrap().0;
    assert_eq!(h.state().views[i].session.compare_marks.len(), 2);
    // Side by side: the old file's half shades its side of the changes and follows the new
    // file's zoom; "New file only" ends it.
    assert!(h.state().compare.as_ref().unwrap().side_by_side, "side by side on a wide window");
    let old_i = h.state().views.iter().position(|v| v.id == h.state().compare.as_ref().unwrap().old).unwrap();
    assert_eq!(h.state().views[old_i].session.compare_marks.len(), 2, "replaced words shaded on the old file too");
    assert!(h.state().views[old_i].session.flash.is_some(), "the old half jumped to the change");
    h.state_mut().views[i].view.zoom = 1.5;
    h.state_mut().views[i].view.fit = craft::pages::Fit::None;
    h.run_steps(3);
    assert_eq!((h.state().views[old_i].view.zoom, h.state().views[old_i].view.fit), (1.5, craft::pages::Fit::None), "the old half follows");
    h.get_by_label("New file only").click();
    h.run_steps(2);
    assert!(!h.state().compare.as_ref().unwrap().side_by_side);
    h.get_by_label("Side by side").click();
    h.run_steps(2);
    assert!(h.state().compare.as_ref().unwrap().side_by_side);
    h.get_by_label("New file only").click();
    h.run_steps(2);
    h.get_by_label("Mark as comments").click();
    h.run_steps(3);
    assert_eq!(h.state().session.get(id).unwrap().info.annotations.len(), 2);
    h.get_by_label("Report…").click();
    h.run_steps(3);
    assert_eq!(h.state().session.get(h.state().active_ids().unwrap().1).unwrap().name, "Compare Report.pdf");
}

/// Two versions compared side by side (old `v1.pdf` left, new `v2.pdf` right).
fn side_by_side() -> Harness<'static, PdfCraftApp> {
    let s = Session::new();
    let v1 = s.create_from_text("t", "Delivery within five days. Returns accepted.").unwrap().to_vec();
    let v2 = s.create_from_text("t", "Delivery within three days. Returns accepted for a week.").unwrap().to_vec();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "v1.pdf", None, v1.clone()).unwrap();
            app.open_bytes(&egui::Context::default(), "v2.pdf", None, v2.clone()).unwrap();
            app
        }
    });
    h.run_steps(4);
    assert!(h.execute("doc.compare"));
    h.run_steps(2);
    h.get_by_label("Compare").click();
    h.run_steps(3);
    assert!(h.state().compare.as_ref().unwrap().side_by_side);
    h
}

/// #3915: a half that closes its own tab while it draws (its snapshot bar's Close sets
/// `close_requested`) must not leave the frame indexing the closed tab. Either half.
#[test]
fn closing_either_half_of_a_side_by_side_comparison_keeps_the_app_running() {
    for (half, name) in [(1, "v2.pdf"), (0, "v1.pdf")] {
        let mut h = side_by_side();
        let c = h.state().compare.as_ref().unwrap();
        let id = if half == 1 { c.new } else { c.old };
        let i = h.state().views.iter().position(|v| v.id == id).unwrap();
        h.state_mut().views[i].close_requested = true;
        h.run_steps(3);
        let s = h.state();
        assert_eq!(s.views.len(), 1, "the {name} tab closed");
        assert!(s.views.iter().all(|v| v.id != id));
    }
}

/// Two versions whose differences are of both kinds: a replaced word (text) and a rectangle
/// drawn far below the text (visual only, no text change explains it).
fn text_and_visual_versions() -> (Vec<u8>, Vec<u8>) {
    let mut s = Session::new();
    let v1 = s.create_from_text("t", "Delivery within five days. Returns accepted.").unwrap().to_vec();
    let text = s.create_from_text("t", "Delivery within three days. Returns accepted.").unwrap();
    let id = s.open("v2.pdf", None, text, None).unwrap();
    let square = pdfcraft_engine::Shape::Rectangle { rect: [100.0, 80.0, 300.0, 200.0] };
    let style = pdfcraft_engine::Style::default_for(&square);
    let new = pdfcraft_engine::NewAnnotation { page: 0, shape: square, style, contents: String::new(), author: "Ada".into() };
    s.apply(id, pdfcraft_engine::Edit::AddAnnotation(new)).unwrap();
    (v1, s.save_bytes(id).unwrap().to_vec())
}

/// The Compare panel's Show: Text / Visual filter, on both halves: Text takes the text changes
/// out of the list and the shading, Visual takes the visual differences (counted, never listed)
/// out of the shading, and each brings them back.
#[test]
fn compare_filters_hide_text_or_visual_changes() {
    let (v1, v2) = text_and_visual_versions();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "v1.pdf", None, v1.clone()).unwrap();
            app.open_bytes(&egui::Context::default(), "v2.pdf", None, v2.clone()).unwrap();
            app
        }
    });
    h.run_steps(4);
    h.state_mut().compare_old = h.state().views.first().map(|v| v.id);
    let ctx = h.ctx.clone();
    h.state_mut().run_compare(&ctx);
    h.run_steps(3);
    let new_i = h.state().active_ids().unwrap().0;
    let old_i = h.state().views.iter().position(|v| v.id == h.state().compare.as_ref().unwrap().old).unwrap();
    // Visual differences are shaded orange (compare_ui::VISUAL), text changes in their kind's colour.
    let visual = egui::Color32::from_rgb(0xF0, 0x8C, 0x1A);
    let kinds = |h: &Harness<'_, PdfCraftApp>, i: usize| {
        let marks = &h.state().views[i].session.compare_marks;
        (marks.iter().filter(|m| m.2 != visual).count(), marks.iter().filter(|m| m.2 == visual).count())
    };
    let (text_new, visual_new) = kinds(&h, new_i);
    let (text_old, visual_old) = kinds(&h, old_i);
    assert!(text_new > 0 && visual_new > 0, "the fixture has both kinds on the new file: {text_new} text, {visual_new} visual");
    assert!(text_old > 0 && visual_old > 0, "and on the old file: {text_old} text, {visual_old} visual");
    h.get_by_label_contains("\"five\" → \"three\"");

    h.get_by_label("Text").click();
    h.run_steps(2);
    assert!(h.query_by_label_contains("\"five\" → \"three\"").is_none(), "text changes leave the list");
    assert_eq!(kinds(&h, new_i), (0, visual_new), "and the new file's shading");
    assert_eq!(kinds(&h, old_i), (0, visual_old), "and the old file's");

    h.get_by_label("Visual").click();
    h.run_steps(2);
    assert_eq!(kinds(&h, new_i), (0, 0));
    assert_eq!(kinds(&h, old_i), (0, 0));

    h.get_by_label("Text").click();
    h.run_steps(2);
    h.get_by_label_contains("\"five\" → \"three\"");
    assert_eq!(kinds(&h, new_i), (text_new, 0), "text back, visual still hidden");
    assert_eq!(kinds(&h, old_i), (text_old, 0));
}

#[test]
fn pdfa_dialog_verifies_and_converts() {
    let doc = Session::new().create_from_text("t", "Keep forever").unwrap().to_vec();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "keep.pdf", None, doc.clone()).unwrap();
            app
        }
    });
    h.run_steps(4);
    assert!(h.execute("standards.pdfa"));
    h.run_steps(2);
    h.get_by_label("Declared conformance: none");
    assert!(h.query_by_label("Remove PDF/A identification").is_none(), "nothing to remove yet");
    h.get_by_label("Verify").click();
    h.run_steps(3);
    // A finding's row is named by its text, then its clause and severity.
    assert!(h.query_all_by_label_contains("The document has no XMP metadata").next().is_some(), "the missing XMP is a finding");
    h.get_by_label("Save as PDF/A").click();
    h.run_steps(3);
    h.get_by_label("Declared conformance: PDF/A-2b");
    // The issues are the dialog's findings: the one left over is shown as not fixable here.
    assert!(!h.query_all_by_label_contains("not fixable here").collect::<Vec<_>>().is_empty(), "the remaining finding says it is not fixable");
    let id = h.state().active_ids().unwrap().1;
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), Some("Save as PDF/A-2b"));
    h.get_by_label("Remove PDF/A identification").click();
    h.run_steps(3);
    h.get_by_label("Declared conformance: none");
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), Some("Remove PDF/A identification"));
}

/// A one-page PDF whose XMP declares the given `pdfaid`/`pdfuaid` attributes.
fn declaring(ids: &str) -> Vec<u8> {
    let xmp = format!(
        "<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\" \
         xmlns:pdfaid=\"http://www.aiim.org/pdfa/ns/id/\" xmlns:pdfuaid=\"http://www.aiim.org/pdfua/ns/id/\" {ids}/></rdf:RDF>"
    );
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R /Metadata 4 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Resources << >> >>".to_string(),
        format!("<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n{xmp}\nendstream", xmp.len()),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    pdf
}

#[test]
fn pdfa_dialog_shows_a_declared_pdfua() {
    // The dialog read only the PDF/A identification, so a PDF/UA-1 document showed "none" (#1309).
    for (ids, shown) in [
        ("pdfuaid:part=\"1\"", "Declared conformance: PDF/UA-1"),
        ("pdfaid:part=\"2\" pdfaid:conformance=\"B\" pdfuaid:part=\"1\"", "Declared conformance: PDF/A-2b, PDF/UA-1"),
    ] {
        let doc = declaring(ids);
        let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
            crate::support::install_runtime(&cc.egui_ctx);
            {
                let mut app = crate::control::new_app();
                app.set_option(&egui::Context::default(), "language", "en").unwrap();
                app.open_bytes(&egui::Context::default(), "ua.pdf", None, doc.clone()).unwrap();
                app
            }
        });
        h.run_steps(4);
        assert!(h.execute("standards.pdfa"));
        h.run_steps(2);
        h.get_by_label(shown);
    }
}

#[test]
fn export_to_word_html_and_rtf() {
    let doc = Session::new().create_from_text("t", "Exported words").unwrap().to_vec();
    for ext in ["docx", "pptx", "html", "rtf"] {
        // Each save is answered with the suggested name in the suggested folder.
        let files = std::sync::Arc::new(craft::host::ScriptedFiles::new().saving_suggested());
        let (app_files, doc) = (files.clone(), doc.clone());
        let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
            crate::support::install_runtime(&cc.egui_ctx);
            let mut app = crate::control::app_with_files(app_files);
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "e.pdf", None, doc).unwrap();
            app
        });
        h.run_steps(4);
        assert!(h.execute(&format!("export.{ext}")));
        // The picker's answer is taken on a later frame.
        h.run_steps(3);
        let request = files.requests().pop().expect("the export asked where to save");
        let path = request.directory.or(request.default_directory).unwrap_or_default().join(request.file_name.expect("a suggested name"));
        let bytes = files.file(&path).unwrap_or_else(|| panic!("{ext} was written"));
        assert!(bytes.len() > 40, "{ext}");
        if ext == "html" {
            assert!(String::from_utf8_lossy(&bytes).contains("Exported words"));
        }
    }
}

/// Only `v2.pdf` open, and a file picker that answers Browse… with `picked`.
fn only_the_new_version_open(picked: craft::host::Picked) -> Harness<'static, PdfCraftApp> {
    only_the_new_version_answering(vec![picked])
}

/// Only `v2.pdf` open, Compare Files open with Browse… clicked, and a file picker that answers
/// each Browse… with the next of `picks`.
fn only_the_new_version_answering(picks: Vec<craft::host::Picked>) -> Harness<'static, PdfCraftApp> {
    versions_open_answering(Vec::new(), picks)
}

/// `open` (name, text) open in tabs, then `v2.pdf`, the active one, Compare Files open with
/// Browse… clicked, and a file picker that answers each Browse… with the next of `picks`.
fn versions_open_answering(open: Vec<(&'static str, &'static str)>, picks: Vec<craft::host::Picked>) -> Harness<'static, PdfCraftApp> {
    let v2 = Session::new().create_from_text("t", "Delivery within three days. Returns accepted for a week.").unwrap().to_vec();
    let open: Vec<(&str, Vec<u8>)> =
        open.into_iter().map(|(name, text)| (name, Session::new().create_from_text("t", text).unwrap().to_vec())).collect();
    let host = crate::support::host_with_files(craft::host::ScriptedFiles::answering(picks));
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(host);
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        for (name, bytes) in &open {
            app.open_bytes(&egui::Context::default(), name, None, bytes.clone()).unwrap();
        }
        app.open_bytes(&egui::Context::default(), "v2.pdf", None, v2.clone()).unwrap();
        app
    });
    h.run_steps(4);
    assert!(h.execute("doc.compare"));
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Compare Files").get_by_label("Browse…").click();
    h.run_steps(3);
    h
}

/// #10095: Compare Files takes the older version from disk through Browse…, without opening it
/// first. No tab opens for it, and the active document stays the new version.
#[test]
fn compare_files_browses_for_the_older_version_on_disk() {
    let v1 = Session::new().create_from_text("t", "Delivery within five days. Returns accepted.").unwrap().to_vec();
    let mut h = only_the_new_version_open(craft::host::Picked::Contents(vec![("v1.pdf".into(), v1)]));
    h.get_by_label("Compare").click();
    h.run_steps(3);
    assert!(!h.state().compare.as_ref().unwrap().result.changes.is_empty(), "the differences are found");
    assert_eq!(crate::support::right(h.state()), Some(RightPanel::Compare));
    let state = h.state();
    assert_eq!(state.views.len(), 1, "no tab for the older version");
    let new = state.active_ids().unwrap().1;
    assert_eq!(state.session.get(new).unwrap().name, "v2.pdf");
    let compare = state.compare.as_ref().unwrap();
    assert_eq!((compare.new, compare.side_by_side), (new, false));
    assert_eq!(state.session.get(compare.old).unwrap().name, "v1.pdf");
    assert!(h.query_by_label("Side by side").is_none(), "no layout choice for a file without a tab");
}

/// #10095: the older version loaded from disk goes with the comparison: Clear closes it.
#[test]
fn compare_files_closes_the_file_from_disk_with_the_comparison() {
    let v1 = Session::new().create_from_text("t", "Delivery within five days. Returns accepted.").unwrap().to_vec();
    let mut h = only_the_new_version_open(craft::host::Picked::Contents(vec![("v1.pdf".into(), v1)]));
    h.get_by_label("Compare").click();
    h.run_steps(3);
    let loaded = h.state().compare.as_ref().unwrap().old;
    h.get_by_label("Clear").click();
    h.run_steps(2);
    assert!(h.state().compare.is_none());
    assert!(h.state().session.get(loaded).is_none(), "Clear closes the file loaded from disk");
}

/// #10095: a chosen file that can't be opened is reported in the dialog, which stays open for
/// another choice.
#[test]
fn compare_files_keeps_the_dialog_open_when_the_chosen_file_cannot_be_opened() {
    let mut h = only_the_new_version_open(craft::host::Picked::Contents(vec![("notes.pdf".into(), b"not a PDF".to_vec())]));
    h.get_by_label("Compare").click();
    h.run_steps(3);
    let dialog = h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Compare Files");
    dialog.get_by_label_contains("Couldn't open notes.pdf");
    assert!(h.state().compare.is_none());
    assert_eq!(h.state().views.len(), 1);
}

/// #10095: closing the new version's tab closes the older version loaded for its comparison.
#[test]
fn compare_files_closes_the_file_from_disk_with_the_new_version() {
    let v1 = Session::new().create_from_text("t", "Delivery within five days. Returns accepted.").unwrap().to_vec();
    let mut h = only_the_new_version_open(craft::host::Picked::Contents(vec![("v1.pdf".into(), v1)]));
    h.get_by_label("Compare").click();
    h.run_steps(3);
    let loaded = h.state().compare.as_ref().unwrap().old;
    h.state_mut().close_tab(0);
    h.run_steps(2);
    assert!(h.state().session.get(loaded).is_none(), "the file loaded from disk goes with the new version");
}

/// #10095: the next comparison closes the older version the last one loaded from disk.
#[test]
fn compare_files_closes_the_last_file_from_disk_on_the_next_comparison() {
    let v1 = Session::new().create_from_text("t", "Delivery within five days. Returns accepted.").unwrap().to_vec();
    let v0 = Session::new().create_from_text("t", "Delivery within a month.").unwrap().to_vec();
    let picks = vec![craft::host::Picked::Contents(vec![("v1.pdf".into(), v1)]), craft::host::Picked::Contents(vec![("v0.pdf".into(), v0)])];
    let mut h = only_the_new_version_answering(picks);
    h.get_by_label("Compare").click();
    h.run_steps(3);
    let first = h.state().compare.as_ref().unwrap().old;
    assert!(h.execute("doc.compare"));
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Compare Files").get_by_label("Browse…").click();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Compare Files").get_by_label("Compare").click();
    h.run_steps(3);
    let state = h.state();
    assert!(state.session.get(first).is_none(), "the first file from disk is closed");
    assert_eq!(state.session.get(state.compare.as_ref().unwrap().old).unwrap().name, "v0.pdf");
}

/// A PDF that opens without a password but doesn't allow copying, so it can't be compared.
fn copy_restricted() -> Vec<u8> {
    let bytes = Session::new().create_from_text("t", "Delivery within five days.").unwrap().to_vec();
    let mut doc = pdfcraft_cos::Document::open(std::sync::Arc::new(bytes)).unwrap();
    doc.set_encryption_legacy(&pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes256,
        user_password: "",
        owner_password: "owner",
        permissions: -1 ^ 0b1_0000,
        encrypt_metadata: true,
        seed: [4; 32],
    })
    .unwrap();
    pdfcraft_cos::write_full(&doc, &Default::default()).unwrap()
}

/// #10095: a file from disk that opens but can't be compared (copying not allowed) is reported
/// in the dialog, which stays open, and is closed again. Another Browse… then compares.
#[test]
fn compare_files_keeps_the_dialog_open_when_the_chosen_file_cannot_be_compared() {
    let v1 = Session::new().create_from_text("t", "Delivery within five days. Returns accepted.").unwrap().to_vec();
    let picks = vec![
        craft::host::Picked::Contents(vec![("restricted.pdf".into(), copy_restricted())]),
        craft::host::Picked::Contents(vec![("v1.pdf".into(), v1)]),
    ];
    let mut h = only_the_new_version_answering(picks);
    let docs = h.state().session.docs().len();
    h.get_by_label("Compare").click();
    h.run_steps(3);
    let dialog = h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Compare Files");
    dialog.get_by_label_contains("copying");
    assert!(h.state().compare.is_none());
    assert_eq!(h.state().session.docs().len(), docs, "the file that couldn't be compared is closed");
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Compare Files").get_by_label("Browse…").click();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Compare Files").get_by_label("Compare").click();
    h.run_steps(3);
    assert!(h.query_by_role_and_label(egui::accesskit::Role::Dialog, "Compare Files").is_none());
    let compare = h.state().compare.as_ref().unwrap();
    assert_eq!(h.state().session.get(compare.old).unwrap().name, "v1.pdf");
}

/// #10095: choosing an open document after Browse… compares that document: the file row empties.
#[test]
fn compare_files_takes_the_open_document_chosen_after_browsing() {
    let v1 = Session::new().create_from_text("t", "Delivery within five days. Returns accepted.").unwrap().to_vec();
    let mut h = versions_open_answering(
        vec![("v0.pdf", "Delivery within a month."), ("v1-open.pdf", "Delivery within a week.")],
        vec![craft::host::Picked::Contents(vec![("v1.pdf".into(), v1)])],
    );
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Old file").click();
    h.run_steps(2);
    // The list's entry: the tab of the same name comes first.
    h.query_all_by_label("v1-open.pdf").last().expect("listed").click();
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Compare Files").get_by_label("Compare").click();
    h.run_steps(3);
    let compare = h.state().compare.as_ref().unwrap();
    assert_eq!(h.state().session.get(compare.old).unwrap().name, "v1-open.pdf");
}

/// #10095: with one other document open, it is shown in "Old file" before Browse…. Choosing it
/// again after Browse… still makes it the older version.
#[test]
fn compare_files_takes_the_only_open_document_chosen_again_after_browsing() {
    let v1 = Session::new().create_from_text("t", "Delivery within five days. Returns accepted.").unwrap().to_vec();
    let mut h =
        versions_open_answering(vec![("v1-open.pdf", "Delivery within a week.")], vec![craft::host::Picked::Contents(vec![("v1.pdf".into(), v1)])]);
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Old file").click();
    h.run_steps(2);
    // The list's entry: the tab of the same name comes first.
    h.query_all_by_label("v1-open.pdf").last().expect("listed").click();
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Compare Files").get_by_label("Compare").click();
    h.run_steps(3);
    let compare = h.state().compare.as_ref().unwrap();
    assert_eq!(h.state().session.get(compare.old).unwrap().name, "v1-open.pdf");
}

/// #10095: with another document open, the file Browse… chose is the older version when
/// Compare follows directly, and no tab opens for it.
#[test]
fn compare_files_takes_the_browsed_file_over_an_open_document() {
    let v1 = Session::new().create_from_text("t", "Delivery within five days. Returns accepted.").unwrap().to_vec();
    let mut h =
        versions_open_answering(vec![("v1-open.pdf", "Delivery within a week.")], vec![craft::host::Picked::Contents(vec![("v1.pdf".into(), v1)])]);
    let tabs = h.state().views.len();
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Compare Files").get_by_label("Compare").click();
    h.run_steps(3);
    let compare = h.state().compare.as_ref().unwrap();
    assert_eq!(h.state().session.get(compare.old).unwrap().name, "v1.pdf");
    assert_eq!(h.state().views.len(), tabs);
}

/// #10095: the newer version is the one the dialog shows. When another tab became active while
/// it was open, OK is refused in the dialog and nothing is loaded or compared.
#[test]
fn compare_files_refuses_when_the_active_document_changed() {
    let v1 = Session::new().create_from_text("t", "Delivery within five days. Returns accepted.").unwrap().to_vec();
    let mut h =
        versions_open_answering(vec![("v1-open.pdf", "Delivery within a week.")], vec![craft::host::Picked::Contents(vec![("v1.pdf".into(), v1)])]);
    let docs = h.state().session.docs().len();
    h.state_mut().active = Some(0);
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Compare Files").get_by_label("Compare").click();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Compare Files");
    assert!(h.state().compare.is_none());
    assert_eq!(h.state().session.docs().len(), docs, "nothing is loaded");
}

/// #10095: with no active document when OK comes, nothing is loaded, and the file loaded for the
/// last comparison is still the one that gets closed with it.
#[test]
fn compare_files_refuses_without_an_active_document() {
    let v1 = Session::new().create_from_text("t", "Delivery within five days. Returns accepted.").unwrap().to_vec();
    let v0 = Session::new().create_from_text("t", "Delivery within a month.").unwrap().to_vec();
    let picks = vec![craft::host::Picked::Contents(vec![("v1.pdf".into(), v1)]), craft::host::Picked::Contents(vec![("v0.pdf".into(), v0)])];
    let mut h = only_the_new_version_answering(picks);
    h.get_by_label("Compare").click();
    h.run_steps(3);
    let first = h.state().compare.as_ref().unwrap().old;
    assert!(h.execute("doc.compare"));
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Compare Files").get_by_label("Browse…").click();
    h.run_steps(3);
    let docs = h.state().session.docs().len();
    h.state_mut().active = None;
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Compare Files").get_by_label("Compare").click();
    h.run_steps(3);
    assert_eq!(h.state().session.docs().len(), docs, "nothing is loaded");
    assert_eq!(h.state().compare.as_ref().map(|c| c.old), Some(first), "the first comparison stands");
    h.state_mut().active = Some(0);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Compare Files").get_by_label("Cancel").click();
    h.run_steps(2);
    h.get_by_label("Clear").click();
    h.run_steps(2);
    assert!(h.state().session.get(first).is_none(), "Clear still closes the first file");
}
