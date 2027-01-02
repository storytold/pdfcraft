//! Compare files in the real shell (egui_kittest): the dialog, the Compare panel, marks and
//! the report.

use crate::support::AppHarness as _;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use pdfcraft_engine::Session;
use pdfcraft_engine::pdfa::Level;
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
    // A blank page: no fonts to embed, so conversion can identify it as PDF/A (#6845).
    let doc = Session::new().create_blank(612.0, 792.0, 1).unwrap().to_vec();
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
    let id = h.state().active_ids().unwrap().1;
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), Some("Save as PDF/A-2b"));
    h.get_by_label("Remove PDF/A identification").click();
    h.run_steps(3);
    h.get_by_label("Declared conformance: none");
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), Some("Remove PDF/A identification"));
}

/// Converting a file whose font is not embedded leaves a finding the dialog shows
/// as not fixable, and the file is not identified as PDF/A (#6845).
#[test]
fn pdfa_dialog_shows_what_conversion_cannot_fix() {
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
    h.get_by_label("Save as PDF/A").click();
    h.run_steps(3);
    // The issues are the dialog's findings: the one left over is shown as not fixable here.
    assert!(!h.query_all_by_label_contains("not fixable here").collect::<Vec<_>>().is_empty(), "the remaining finding says it is not fixable");
    h.get_by_label("Declared conformance: none");
    assert!(h.query_by_label("Remove PDF/A identification").is_none(), "no identification was added");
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

/// A one-page PDF 2.0 file that PDF/A-4 asks nothing more of, declaring PDF/A-4 with the
/// conformance letter `conformance` (none for PDF/A-4 itself).
fn pdfa4(conformance: &str) -> Vec<u8> {
    let conformance = if conformance.is_empty() { String::new() } else { format!("<pdfaid:conformance>{conformance}</pdfaid:conformance>") };
    let xmp = format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\
         <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\" \
         xmlns:pdfaid=\"http://www.aiim.org/pdfa/ns/id/\"><pdfaid:part>4</pdfaid:part><pdfaid:rev>2020</pdfaid:rev>{conformance}\
         </rdf:Description></rdf:RDF></x:xmpmeta>\n<?xpacket end=\"w\"?>"
    );
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R /Metadata 4 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Resources << >> >>".to_string(),
        format!("<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n{xmp}\nendstream", xmp.len()),
    ];
    let mut pdf = b"%PDF-2.0\n%\xE2\xE3\xCF\xD3\n".to_vec();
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
    let id = "/ID [<00112233445566778899AABBCCDDEEFF> <00112233445566778899AABBCCDDEEFF>]";
    pdf.extend_from_slice(format!("trailer\n<< /Size 5 /Root 1 0 R {id} >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    pdf
}

/// Standards ▸ PDF/A opens on the level the document declares when it verifies that level, so a
/// PDF/A-4 file is checked against PDF/A-4's own rules and not PDF/A-2b's. Save as PDF/A makes only
/// PDF/A-2b and 3b files, so it isn't offered for the PDF/A-4 levels.
#[test]
fn pdfa_dialog_opens_on_the_declared_level_and_verifies_pdfa4_only() {
    const VERIFIED_ONLY: &str = "PDF/A-4 levels are verified only: Save as PDF/A makes PDF/A-2b and 3b files.";
    let files = [
        ("a4.pdf", pdfa4("")),
        ("a4e.pdf", pdfa4("E")),
        ("a3b.pdf", declaring("pdfaid:part=\"3\" pdfaid:conformance=\"B\"")),
        ("a2a.pdf", declaring("pdfaid:part=\"2\" pdfaid:conformance=\"A\"")),
    ];
    let opened = files.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        for (name, bytes) in &opened {
            app.open_bytes(&egui::Context::default(), name, None, bytes.clone()).unwrap();
        }
        app.active = Some(0);
        app
    });
    h.run_steps(4);
    assert!(h.execute("standards.pdfa"));
    h.run_steps(2);
    assert_eq!(h.state().pdfa.level, Level::A4);
    h.get_by_label("Declared conformance: PDF/A-4");
    h.get_by_label(VERIFIED_ONLY);
    assert!(h.get_by_label("Save as PDF/A").accesskit_node().is_disabled());
    h.get_by_label("Verify").click();
    h.run_steps(3);
    h.get_by_label("PdfCraft's checks found no problems for PDF/A-4. This is not a validator result.");
    // Nothing a click or Enter can reach converts a PDF/A-4 level, and Enter leaves the dialog open.
    let id = h.state().active_ids().unwrap().1;
    h.get_by_label("Save as PDF/A").click();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), None);
    assert!(crate::support::dialog_open(&h));
    // The focused level took the Enter and opened its list; Escape closes the list, not the dialog.
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(crate::support::dialog_open(&h));
    // Another active document gets its own level, and the dialog forgets the last result.
    for (i, level) in [(1, Level::A4e), (2, Level::A3b), (3, Level::A2b)] {
        h.state_mut().active = Some(i);
        h.run_steps(2);
        assert_eq!(h.state().pdfa.level, level, "{}", files[i].0);
        h.get_by_label("Verify to see what the document needs.");
    }
    h.get_by_label("Declared conformance: PDF/A-2a");
    assert!(!h.get_by_label("Save as PDF/A").accesskit_node().is_disabled());
    assert!(h.query_by_label(VERIFIED_ONLY).is_none());
    // A level picked by hand stays while the document stays active, until the dialog opens again.
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Conformance level:").click();
    h.run_steps(2);
    h.get_by_label("PDF/A-4f").click_accesskit();
    h.run_steps(3);
    assert_eq!(h.state().pdfa.level, Level::A4f);
    h.get_by_label(VERIFIED_ONLY);
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(!crate::support::dialog_open(&h));
    assert!(h.execute("standards.pdfa"));
    h.run_steps(2);
    assert_eq!(h.state().pdfa.level, Level::A2b);
}

/// Save as PDF/A is disabled for a PDF/A-4 level, so the dialog opens on its body's first stop
/// rather than on that button. Enter pressed straight after opening keeps the identification: it
/// is not a press of Remove PDF/A identification.
#[test]
fn pdfa_dialog_enter_on_opening_keeps_the_identification() {
    let doc = pdfa4("");
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "a4.pdf", None, doc.clone()).unwrap();
        app
    });
    h.run_steps(4);
    assert!(h.execute("standards.pdfa"));
    h.run_steps(2);
    assert!(h.get_by_label("Save as PDF/A").accesskit_node().is_disabled());
    assert!(!h.get_by_label("Remove PDF/A identification").accesskit_node().is_focused(), "the destructive button does not open focused");
    let id = h.state().active_ids().unwrap().1;
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), None, "Enter changed the document");
    assert!(crate::support::dialog_open(&h));
    h.get_by_label("Declared conformance: PDF/A-4");
    // The Enter went to the conformance level, the body's first stop, which opened its list.
    h.get_by_label("PDF/A-4f");
    assert_eq!(h.state().pdfa.level, Level::A4);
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

/// Two documents of two pages each: the first page is the same, the second differs.
fn two_page_versions() -> (Vec<u8>, Vec<u8>) {
    let lines = |last: &str| (1..=70).map(|n| format!("Clause {n} of the agreement stands.")).chain([last.to_owned()]).collect::<Vec<_>>().join("\n");
    let s = Session::new();
    let old = s.create_from_text("t", &lines("Final line: five days.")).unwrap().to_vec();
    let new = s.create_from_text("t", &lines("Final line: three days and a penalty.")).unwrap().to_vec();
    (old, new)
}

/// Opens the two documents, runs Compare and returns the harness with the panel showing.
fn compared(v1: Vec<u8>, v2: Vec<u8>) -> Harness<'static, PdfCraftApp> {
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
    h
}

/// The panel's list goes on to the last difference: it stopped at 2,000 while the counts above it
/// gave them all.
#[test]
fn the_list_of_differences_reaches_the_last_one() {
    let text = |changed: &str| {
        let words: Vec<String> = (0..2005).map(|n| format!("k{n} {changed}{n}")).collect();
        words.chunks(8).map(|line| line.join(" ")).collect::<Vec<_>>().join("\n")
    };
    let s = Session::new();
    let old = s.create_from_text("t", &text("a")).unwrap().to_vec();
    let new = s.create_from_text("t", &text("b")).unwrap().to_vec();
    let mut h = compared(old, new);
    h.get_by_label("2005 Replaced");
    h.get_by_label_contains("\"a0\" → \"b0\"").click();
    h.run_steps(2);
    h.key_press(egui::Key::End);
    h.run_steps(3);
    assert_eq!(h.state().compare.as_ref().unwrap().selected, Some(2004));
}

/// The Compare panel keeps each page's similarity in a collapsed "Page similarity" section: the
/// same page reads 100%, the page that differs reads lower and never 100%.
#[test]
fn compare_panel_shows_each_pages_similarity() {
    let (v1, v2) = two_page_versions();
    let mut h = compared(v1, v2);
    let sim = h.state().compare.as_ref().unwrap().similarity.clone();
    assert_eq!(sim.len(), 2, "both pages scored: {sim:?}");
    assert!(h.query_by_label_contains("New file, page 1:").is_none(), "the scores are hidden until the section opens");
    h.get_all_by_label("Page similarity").last().unwrap().click();
    h.run_steps(3);
    h.get_by_label("New file, page 1: 100% alike");
    assert!(h.query_by_label_contains("New file, page 2: ").is_some(), "the second page shows a score");
    assert!(h.query_by_label("New file, page 2: 100% alike").is_none(), "a page that differs is not shown as 100%");
    assert!(h.query_by_label_contains("not scored").is_none(), "every page was scored");
}

/// A page the other file lacks is reported as not scored rather than dropped silently.
#[test]
fn compare_panel_says_how_many_pages_were_not_scored() {
    let (_, v2) = two_page_versions();
    let s = Session::new();
    let lines = (1..=200).map(|n| format!("Clause {n} of the agreement stands.")).collect::<Vec<_>>().join(
        "
",
    );
    let long = s.create_from_text("t", &lines).unwrap().to_vec();
    let mut h = compared(long, v2);
    let (s1, s2) = {
        let c = h.state().compare.as_ref().unwrap();
        (c.similarity.len(), c.unscored)
    };
    assert!(s2 >= 1, "the longer file has pages the shorter lacks ({s1} scored, {s2} not)");
    h.get_all_by_label("Page similarity").last().unwrap().click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("were not scored").is_some() || h.query_by_label_contains("was not scored").is_some());
}

/// The older file need not be open in a tab: its extra pages still count as not scored.
#[test]
fn pages_only_in_an_older_file_without_a_tab_count_as_not_scored() {
    let (_, v2) = two_page_versions();
    let ctx = egui::Context::default();
    let mut app = crate::control::new_app();
    let lines = (1..=200).map(|n| format!("Clause {n} of the agreement stands.")).collect::<Vec<_>>().join("\n");
    let long = app.session.create_from_text("t", &lines).unwrap();
    let old = app.session.open("long.pdf", None, long, None).unwrap();
    app.open_bytes(&ctx, "v2.pdf", None, v2).unwrap();
    assert!(app.views.iter().all(|v| v.id != old), "the older file has no tab");
    app.compare_old = Some(old);
    app.run_compare(&ctx);
    let c = app.compare.as_ref().unwrap();
    assert!(c.unscored >= 1, "the older file's extra pages are not scored ({} scored, {} not)", c.similarity.len(), c.unscored);
}
