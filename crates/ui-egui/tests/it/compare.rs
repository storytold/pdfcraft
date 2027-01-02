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

/// A page that PdfCraft finds no problems with for PDF/X-1a:2003, its output intent a characterization in the ICC
/// registry.
fn pdfx1a() -> Vec<u8> {
    let content = "0 0 0 1 k 20 20 100 100 re f";
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /OutputIntents [<< /Type /OutputIntent /S /GTS_PDFX /OutputConditionIdentifier (CGATS TR 001) \
         /RegistryName (http://www.color.org) >>] >>"
            .to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /TrimBox [10 10 190 290] /Contents 4 0 R /Resources << >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size 5 /Root 1 0 R /Info << /GTS_PDFXVersion (PDF/X-1a:2003) /Trapped /False >> /ID [<0A0B> <0A0B>] >>\nstartxref\n{xref}\n%%EOF\n"
        )
        .as_bytes(),
    );
    out
}

fn pdfx_harness(language: &'static str, doc: Vec<u8>) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", language).unwrap();
        app.open_bytes(&egui::Context::default(), "press.pdf", None, doc.clone()).unwrap();
        app
    });
    h.run_steps(4);
    h
}

const NO_PDFX_PROBLEMS: &str = "PdfCraft's checks found no problems for PDF/X-1a:2003. This is not a validator result.";

#[test]
fn pdfx_dialog_verifies_the_level_the_document_declares() {
    let mut h = pdfx_harness("en", pdfx1a());
    assert!(h.execute("standards.pdfx"));
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "PDF/X");
    h.get_by_label("Declared conformance: PDF/X-1a:2003");
    h.get_by_label("Output intent: CGATS TR 001");
    h.get_by_label("Verify to see what the document needs.");
    h.get_by_label("Verify").click();
    h.run_steps(3);
    // The result names the level: the declared one.
    h.get_by_label(NO_PDFX_PROBLEMS);
    // Verifying changes nothing.
    let id = h.state().active_ids().unwrap().1;
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), None);
    assert!(!h.state().session.get(id).unwrap().dirty);
}

#[test]
fn pdfx_dialog_drops_a_result_once_another_document_is_active() {
    let mut h = pdfx_harness("en", pdfx1a());
    assert!(h.execute("standards.pdfx"));
    h.run_steps(2);
    h.get_by_label("Verify").click();
    h.run_steps(3);
    h.get_by_label(NO_PDFX_PROBLEMS);
    let plain = Session::new().create_from_text("t", "Proof").unwrap().to_vec();
    h.state_mut().open_bytes(&egui::Context::default(), "other.pdf", None, plain).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label(NO_PDFX_PROBLEMS).is_none(), "the result was about press.pdf");
    h.get_by_label("Verify to see what the document needs.");
}

#[test]
fn pdfx_dialog_lists_what_breaks_the_level() {
    let plain = Session::new().create_from_text("t", "Proof").unwrap().to_vec();
    let mut h = pdfx_harness("en", plain);
    assert!(h.execute("standards.pdfx"));
    h.run_steps(2);
    h.get_by_label("Verify").click();
    h.run_steps(3);
    // A document that declares nothing is checked as PDF/X-4, whose part of ISO 15930 the detail names.
    assert!(h.query_all_by_label_contains("pdfx.output-intent").next().is_some(), "the missing output intent is a finding");
    assert!(h.query_all_by_label_contains("ISO 15930-7 · ").next().is_some(), "checked as PDF/X-4");
}

#[test]
fn pdfx_dialog_lists_what_breaks_the_level_in_the_interface_language() {
    if crate::support::skip_without_catalogs("pdfx_dialog_lists_what_breaks_the_level_in_the_interface_language") {
        return;
    }
    let plain = Session::new().create_from_text("t", "Proof").unwrap().to_vec();
    let mut h = pdfx_harness("es", plain);
    assert!(h.execute("standards.pdfx"));
    h.run_steps(2);
    h.get_by_label("Verificar").click();
    h.run_steps(3);
    for said in ["No hay propósito de salida PDF/X (GTS_PDFX)", "La página no tiene ni TrimBox ni ArtBox (página 1)"] {
        assert!(h.query_all_by_label_contains(said).next().is_some(), "{said}");
    }
}

#[test]
fn pdfx4_export_selects_x4_even_for_an_earlier_print_standard() {
    let mut h = pdfx_harness("en", pdfx1a());
    assert!(h.execute("standards.pdfx-save"));
    h.run_steps(3);
    h.get_by_label("Save PDF/X-4 with a printer profile…");
    h.get_by_label("Save PDF/X-4 with the existing output intent…").click();
    h.run_steps(3);
    // A named condition alone cannot be reused for X-4: the notice names the rule that stopped the
    // export. The open copy stays unchanged.
    assert!(crate::support::shown_notice(&h).is_some_and(|said| said.contains("pdfx.output-intent")), "the refusal is said");
    let id = h.state().active_ids().unwrap().1;
    let doc = h.state().session.get(id).unwrap();
    assert!(!doc.dirty);
    assert_eq!(doc.pdfx_declared(), Some(pdfcraft_engine::pdfx::Level::X1a2003));
}

/// A blank page open as `job.pdf`, in an app whose file dialogs `files` answers.
fn pdfx4_export_harness(files: std::sync::Arc<craft::host::ScriptedFiles>) -> Harness<'static, PdfCraftApp> {
    let host = crate::support::host_with(std::sync::Arc::new(craft::host::ManualJobs::new()), files);
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(host);
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        let blank = app.session.create_blank(200., 300., 1).unwrap();
        app.open_bytes(&egui::Context::default(), "job.pdf", None, blank.to_vec()).unwrap();
        app
    });
    h.run_steps(4);
    h
}

/// A text box still open when the copy is asked for is in the document the export reads (#10895).
#[test]
fn pdfx4_export_takes_the_text_being_typed() {
    use craft::host::{Picked, ScriptedFiles};
    use std::{path::Path, sync::Arc};
    let profile = Path::new("/in/press.icc");
    let files = Arc::new(
        ScriptedFiles::answering([Picked::Paths(vec![profile.to_owned()]), Picked::Paths(vec!["/out".into()])])
            .with_file(profile, pdfcraft_testkit::gray_printer_profile()),
    );
    let mut h = pdfx4_export_harness(files.clone());
    let draft = pdfcraft_ui_egui::TextDraft::new(0, None, [20.0, 135.0, 140.0, 155.0], "On the sheet".into(), Default::default());
    h.state_mut().views[0].session.content.draft = Some(draft);
    assert!(h.execute("standards.pdfx-save"));
    h.run_steps(3);
    h.get_by_label("Save PDF/X-4 with a printer profile…").click();
    h.run_steps(8);
    let doc = h.state().session.get(h.state().active_ids().unwrap().1).unwrap();
    assert_eq!(doc.added().len(), 1, "the typed text is in the document");
    // The export read the document with the text in it: the text's standard font is not embedded,
    // so the checks stop the copy. Read before the text was there, the blank page is written, as
    // the next test shows.
    let said = crate::support::shown_notice(&h);
    assert!(files.written().is_empty(), "{:?}", files.written());
    assert!(said.as_deref().is_some_and(|said| said.contains("pdfx.fonts")), "{said:?}");
}

#[test]
fn pdfx4_export_uses_the_picked_profile_and_keeps_an_existing_copy() {
    use craft::host::{Picked, ScriptedFiles};
    use std::{path::Path, sync::Arc};
    let profile = Path::new("/in/press.icc");
    let existing = Path::new("/out/job (PDF-X-4).pdf");
    let files = Arc::new(
        ScriptedFiles::answering([Picked::Paths(vec![profile.to_owned()]), Picked::Paths(vec!["/out".into()])])
            .with_file(profile, pdfcraft_testkit::gray_printer_profile())
            .with_file(existing, b"earlier job".to_vec()),
    );
    let mut h = pdfx4_export_harness(files.clone());
    assert!(h.execute("standards.pdfx-save"));
    h.run_steps(3);
    h.get_by_label("Save PDF/X-4 with a printer profile…").click();
    h.run_steps(8);
    assert_eq!(files.file(existing).unwrap(), b"earlier job");
    let writes = files.written();
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert_eq!(writes[0].parent(), Some(Path::new("/out")));
    let mut check = Session::new();
    let id = check.open("copy.pdf", None, Arc::new(files.file(&writes[0]).unwrap()), None).unwrap();
    let copy = check.get(id).unwrap();
    assert_eq!(copy.pdfx_declared(), Some(pdfcraft_engine::pdfx::Level::X4));
    assert!(copy.pdfx_verify(pdfcraft_engine::pdfx::Level::X4).unwrap().is_empty());
    let original = h.state().session.get(h.state().active_ids().unwrap().1).unwrap();
    assert!(!original.dirty);
    assert_eq!(original.pdfx_declared(), None);
}

#[test]
fn pdfx4_export_with_an_embedded_intent_writes_the_pending_text() {
    use craft::host::{Picked, ScriptedFiles};
    use std::sync::Arc;
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec!["/out".into()])]));
    let mut h = pdfx4_export_harness(files.clone());
    let blank = h.state().active_ids().unwrap().1;
    let press = h.state().session.pdfx4_bytes(blank, Some((&pdfcraft_testkit::gray_printer_profile(), "Press"))).unwrap();
    h.state_mut().open_bytes(&egui::Context::default(), "press.pdf", None, press.to_vec()).unwrap();
    h.run_steps(4);
    let (tab, id) = h.state().active_ids().unwrap();
    assert_ne!(id, blank);
    // The Greek letter selects the embedded face. Keep the ink compatible with the gray profile.
    let mut style = pdfcraft_engine::AddedText::default();
    style.set_ink(Some(pdfcraft_engine::TextInk::Gray(0.0)));
    let draft = pdfcraft_ui_egui::TextDraft::new(0, None, [20.0, 135.0, 180.0, 155.0], "On the sheet Δ".into(), style);
    h.state_mut().views[tab].session.content.draft = Some(draft);
    assert!(h.execute("standards.pdfx-save"));
    h.run_steps(3);
    assert!(h.state().views[tab].session.content.draft.is_some(), "text must still be pending before export");
    h.get_by_label("Save PDF/X-4 with the existing output intent…").click();
    h.run_steps(8);
    let writes = files.written();
    assert_eq!(writes.len(), 1, "{:?}", crate::support::shown_notice(&h));
    let bytes = Arc::new(files.file(&writes[0]).unwrap());
    let mut check = Session::new();
    let id = check.open("copy.pdf", None, bytes.clone(), None).unwrap();
    let copy = check.get(id).unwrap();
    assert_eq!(copy.pdfx_declared(), Some(pdfcraft_engine::pdfx::Level::X4));
    assert!(copy.pdfx_verify(pdfcraft_engine::pdfx::Level::X4).unwrap().is_empty());
    let mut renderer = pdfcraft_render::PageRenderer::new(bytes, Default::default());
    let page =
        renderer.render(pdfcraft_render::RenderRequest { page: 0, kind: pdfcraft_render::RequestKind::Text, scale: 1.0, ..Default::default() });
    let text = page.text.unwrap().plain_text();
    assert!(text.contains("On the sheet Δ"), "{text:?}");
}
