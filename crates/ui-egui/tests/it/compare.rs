//! Compare files in the real shell (egui_kittest): the dialog, the Compare panel, marks and
//! the report.

use crate::support::AppHarness as _;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable};
use pdfcraft_engine::Session;
use pdfcraft_ui_egui::panes::Place;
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

/// The overlay of the comparison, if it is on: (old page, new page).
fn overlay_pages(h: &Harness<'_, PdfCraftApp>) -> Option<(usize, usize)> {
    h.state().compare.as_ref().and_then(|c| c.overlay.as_ref()).map(|o| (o.old_page, o.new_page))
}

/// The size of the overlay's picture on screen, if there is one.
fn overlay_rendered(h: &Harness<'_, PdfCraftApp>) -> Option<[u32; 2]> {
    h.state().compare.as_ref().and_then(|c| c.overlay.as_ref()).and_then(|o| o.rendered())
}

/// Run until the overlay's picture arrives: it comes from a thread once the view has settled.
fn wait_for_overlay(h: &mut Harness<'_, PdfCraftApp>) {
    for _ in 0..200 {
        if overlay_rendered(h).is_some() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        h.run_steps(1);
    }
    panic!("no overlay was drawn");
}

/// Overlay: the Compare panel draws the old page over the new in place of the page area, the
/// render arrives from its thread, and Side by side takes the overlay away again.
#[test]
fn the_overlay_renders_in_place_of_the_page_and_gives_way_to_side_by_side() {
    let (v1, v2) = text_and_visual_versions();
    let mut h = compared(v1, v2);
    h.get_by_label("Overlay").click();
    h.run_steps(3);
    assert!(overlay_pages(&h).is_some(), "the overlay is on");
    wait_for_overlay(&mut h);
    assert!(overlay_rendered(&h).is_some_and(|[w, hh]| w > 100 && hh > 100), "a render shows: {:?}", overlay_rendered(&h));
    let _ = h.get_by_label_contains("Overlay of the old and new drawings");

    h.get_by_label("Side by side").click();
    h.run_steps(3);
    assert!(overlay_pages(&h).is_none(), "side by side takes the overlay away");
}

/// A picture drawn with something left out never shows without saying so: a change that isn't one
/// would read as real.
#[test]
fn an_overlays_first_picture_comes_with_what_it_left_out() {
    // A colour whose tint transform can't be worked out is painted in a fallback colour.
    let page = |program: &str| {
        let content = "/CS1 cs 0.5 0.5 scn 0 0 100 100 re f";
        format!(
            "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
             2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
             3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /ColorSpace << /CS1 [/DeviceN [/Spot1 /Spot2] /DeviceRGB 5 0 R] >> >> /Contents 4 0 R >> endobj\n\
             4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n\
             5 0 obj << /FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1 0 1] /Length {} >> stream\n{program}\nendstream endobj\n\
             trailer << /Root 1 0 R >>\n%%EOF",
            content.len(),
            program.len()
        )
        .into_bytes()
    };
    let mut h = compared(page("{ pop pop 0 0 0 }"), page("{ pop pop pop }"));
    h.get_by_label("Overlay").click();
    h.run_steps(1);
    wait_for_overlay(&mut h);
    // (The announcement for screen readers holds the same words, but has no place on screen.)
    let said = h.query_all_by_label_contains("drawn in a fallback colour").any(|n| n.accesskit_node().bounding_box().is_some());
    assert!(said, "said over the drawing in the frame that shows the picture");
}

/// Two six-page versions, compared ("Old page n" against "New page n").
fn six_page_comparison() -> Harness<'static, PdfCraftApp> {
    let pages = |prefix: &str| {
        let mut s = Session::new();
        let bytes = s.create_blank(300.0, 400.0, 6).unwrap();
        let id = s.open("p.pdf", None, bytes, None).unwrap();
        for page in 0..6 {
            let text = pdfcraft_engine::AddedText { text: format!("{prefix} {}", page + 1), rect: [20.0, 300.0, 280.0, 340.0], ..Default::default() };
            s.apply(id, pdfcraft_engine::Edit::AddText { page, text }).unwrap();
        }
        s.save_bytes(id).unwrap().to_vec()
    };
    compared(pages("Old page"), pages("New page"))
}

/// The overlay turns both pages together: a wheel notch once the sheet's edge is in view (at the
/// fitted zoom, at once), Page Down and Page Up, and the arrows over the view.
#[test]
fn the_overlay_turns_both_pages_with_the_wheel_keys_and_arrows() {
    let mut h = six_page_comparison();
    h.get_by_label("Overlay").click();
    h.run_steps(3);
    assert_eq!(overlay_pages(&h), Some((0, 0)));
    let view = h.get_by_label_contains("Overlay of the old and new drawings").rect();
    h.hover_at(view.center());
    h.run_steps(2);
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -120.0),
        modifiers: egui::Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(3);
    assert_eq!(overlay_pages(&h), Some((1, 1)), "the wheel down turns both pages");
    h.key_press(egui::Key::PageDown);
    h.run_steps(2);
    assert_eq!(overlay_pages(&h), Some((2, 2)), "Page Down");
    h.key_press(egui::Key::PageUp);
    h.run_steps(2);
    assert_eq!(overlay_pages(&h), Some((1, 1)), "Page Up");
    h.get_by_label("Next page pair").click();
    h.run_steps(2);
    assert_eq!(overlay_pages(&h), Some((2, 2)), "the arrow over the view");
    h.get_by_label("Previous page pair").click();
    h.run_steps(2);
    assert_eq!(overlay_pages(&h), Some((1, 1)));
    assert!(h.query_by_label_contains("drawings, Page 2 of 6").is_some(), "the view's name says the page");
}

/// With the view focused, + zooms in and - out, by keyboard alone, the arrows pan without taking
/// the keyboard away from the view, and Page Down still turns the pages.
#[test]
fn the_focused_overlay_zooms_and_pans_by_keyboard() {
    let mut h = six_page_comparison();
    h.get_by_label("Overlay").click();
    h.run_steps(3);
    let zoom = |h: &Harness<'_, PdfCraftApp>| h.state().compare.as_ref().and_then(|c| c.overlay.as_ref()).and_then(|o| o.zoom()).unwrap();
    h.get_by_label_contains("Overlay of the old and new drawings").focus();
    h.run_steps(2);
    let pan = |h: &Harness<'_, PdfCraftApp>| h.state().compare.as_ref().and_then(|c| c.overlay.as_ref()).unwrap().pan();
    let fitted = zoom(&h);
    // Far enough in for the sheet to be wider and taller than the view.
    for _ in 0..8 {
        h.key_press(egui::Key::Plus);
        h.run_steps(1);
    }
    assert!(zoom(&h) > fitted * 4.0, "+ zooms in");
    let at = pan(&h);
    h.key_press(egui::Key::ArrowRight);
    h.run_steps(2);
    let right = pan(&h);
    assert!(right.x > at.x && (right.y - at.y).abs() < 0.01, "right pans right: {at:?} {right:?}");
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(2);
    let down = pan(&h);
    assert!(down.y > right.y && (down.x - right.x).abs() < 0.01, "down pans down: {right:?} {down:?}");
    for _ in 0..10 {
        h.key_press(egui::Key::Minus);
        h.run_steps(1);
    }
    assert!(zoom(&h) < fitted, "- zooms out, the view still focused after the arrows");
    h.key_press(egui::Key::PageDown);
    h.run_steps(2);
    assert_eq!(overlay_pages(&h), Some((1, 1)), "Page Down turns the pages with the view focused");
}

/// The overlay and the new file's tab show the same page: a page change on the tab (its page box
/// and arrows beside the view) turns the overlay, and a turn of the overlay moves the tab.
#[test]
fn the_overlay_and_the_page_box_beside_it_follow_each_other() {
    let mut h = six_page_comparison();
    h.get_by_label("Overlay").click();
    h.run_steps(3);
    let new_tab = {
        let s = h.state();
        let new = s.compare.as_ref().unwrap().new;
        s.views.iter().position(|v| v.id == new).unwrap()
    };
    h.state_mut().views[new_tab].go_to_page(3);
    h.run_steps(2);
    assert_eq!(overlay_pages(&h).map(|p| p.1), Some(3), "the tab's page turns the overlay");
    h.get_by_label("Previous page pair").click();
    h.run_steps(2);
    assert_eq!(overlay_pages(&h).map(|p| p.1), Some(2));
    assert_eq!(h.state().views[new_tab].view.current, 2, "and the overlay's turn moves the tab");
}

/// The strip over the overlay holds its controls whole, the floating toolbar in its default place
/// covers neither the strip's key nor the fitted sheet, and the panel's page boxes say which is
/// which on screen.
#[test]
fn the_overlay_keeps_clear_of_the_toolbar_and_names_its_page_boxes() {
    let mut h = six_page_comparison();
    h.get_by_label("Overlay").click();
    h.run_steps(4);
    let view = h.get_by_label_contains("Overlay of the old and new drawings").rect();
    let toolbar = h.get_by_role_and_label(Role::Button, "Edit toolbar").rect();
    assert!(toolbar.intersects(view), "the toolbar floats over the view: {toolbar:?} {view:?}");
    let fit = h.get_by_role_and_label(Role::Button, "Fit").rect();
    assert!(fit.max.y <= view.min.y, "Fit ends above the view: {fit:?} {view:?}");
    let key = h.get_by_label("Old: v1.pdf").rect();
    assert!(key.min.x > toolbar.max.x, "the key starts past the toolbar: {key:?} {toolbar:?}");
    let (zoom, pan) = {
        let ov = h.state().compare.as_ref().and_then(|c| c.overlay.as_ref()).unwrap();
        (ov.zoom().unwrap(), ov.pan())
    };
    let sheet = view.min.x - pan.x * zoom;
    assert!(sheet >= toolbar.max.x, "the fitted sheet starts past the toolbar: {sheet} {toolbar:?}");
    for name in ["Old page", "New page"] {
        let _ = h.get_by_role_and_label(Role::Label, name);
    }
}

/// Full screen shows the overlay too, and there and in the window Page Down and the tab's own
/// Ctrl+Page Down each turn one page pair.
#[test]
fn full_screen_keeps_the_overlay_and_a_page_key_turns_one_pair() {
    let mut h = six_page_comparison();
    h.get_by_label("Overlay").click();
    h.run_steps(3);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::PageDown);
    h.run_steps(3);
    assert_eq!(overlay_pages(&h), Some((1, 1)), "Ctrl+Page Down");
    assert!(h.execute("view.previous_page"));
    h.run_steps(3);
    assert_eq!(overlay_pages(&h), Some((0, 0)), "the tab's Previous page button");
    h.get_by_label("Side by side").click();
    h.run_steps(3);
    let current = |h: &Harness<'_, PdfCraftApp>| h.state().views.iter().find(|v| v.id == h.state().compare.as_ref().unwrap().new).unwrap().current();
    assert_eq!(current(&h), 0, "no page step waits for the page view");
    h.get_by_label("Overlay").click();
    h.run_steps(3);
    assert!(h.execute("view.full_screen"));
    h.run_steps(3);
    assert!(h.state().full_screen());
    assert!(h.query_by_label_contains("Overlay of the old and new drawings").is_some(), "the overlay fills the screen");
    let page = overlay_pages(&h).unwrap();
    h.key_press(egui::Key::PageDown);
    h.run_steps(3);
    assert_eq!(overlay_pages(&h), Some((page.0 + 1, page.1 + 1)), "Page Down in full screen");
}

/// With the page keys elsewhere (a dialog open, or split view's other pane active) the overlay
/// stays on its pages; in split view's second pane it shows as in the first.
#[test]
fn the_overlay_leaves_page_keys_to_a_dialog_and_to_the_other_pane() {
    let mut h = six_page_comparison();
    h.get_by_label("Overlay").click();
    h.run_steps(3);
    assert!(h.execute("file.properties"));
    h.run_steps(3);
    h.key_press(egui::Key::PageDown);
    h.run_steps(3);
    assert_eq!(overlay_pages(&h), Some((0, 0)), "a dialog is open");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    let new = h.state().compare.as_ref().unwrap().new;
    let tab = h.state().views.iter().position(|v| v.id == new).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().split_tab(&ctx, tab, false);
    h.run_steps(3);
    assert_eq!(h.query_all_by_label_contains("Overlay of the old and new drawings").count(), 1, "one pane of the two showing the new file");
    // The active second pane shows the page, whose own Next page turns a whole spread there, not the overlay.
    assert_eq!(h.state().active.map(|i| h.state().views[i].place()), Some(Place::Second));
    h.state_mut().run_command(&ctx, "view.layout.two_up");
    h.run_steps(3);
    h.state_mut().run_command(&ctx, "view.next_page");
    h.run_steps(4);
    let second = |h: &Harness<'_, PdfCraftApp>| h.state().views.iter().find(|v| v.id == new && v.place() == Place::Second).unwrap().current();
    assert_eq!((second(&h), overlay_pages(&h)), (2, Some((0, 0))), "each pane its own page");
    let twin = h.state().views.iter().position(|v| v.id == new && v.place() == Place::Main).unwrap();
    h.state_mut().close_tab(twin);
    h.run_steps(3);
    let place = |h: &Harness<'_, PdfCraftApp>| h.state().views.iter().find(|v| v.id == new).unwrap().place();
    assert_eq!(place(&h), Place::Second);
    assert_eq!(h.query_all_by_label_contains("Overlay of the old and new drawings").count(), 1, "shown in the second pane");
    assert_eq!(overlay_pages(&h), Some((2, 2)), "on the page its tab was on");
    h.state_mut().activate_place(Place::Main);
    h.run_steps(2);
    h.key_press(egui::Key::PageDown);
    h.run_steps(3);
    assert_eq!(overlay_pages(&h), Some((2, 2)), "the other pane is active");
}

/// An edit to a compared file is drawn afresh, pages deleted from it leave the page boxes and the
/// overlay, and closing the old file lets its picture go.
#[test]
fn the_overlay_follows_edits_deleted_pages_and_a_closed_file() {
    let mut h = six_page_comparison();
    h.get_by_label("Overlay").click();
    h.run_steps(3);
    wait_for_overlay(&mut h);
    let ctx = h.ctx.clone();
    let text = pdfcraft_engine::AddedText { text: "Added".into(), rect: [20.0, 100.0, 280.0, 140.0], ..Default::default() };
    assert!(h.state_mut().apply_edit(&ctx, pdfcraft_engine::Edit::AddText { page: 0, text }));
    h.run_steps(1);
    assert!(overlay_rendered(&h).is_none(), "the picture from before the edit goes");
    wait_for_overlay(&mut h);
    let new = h.state().compare.as_ref().unwrap().new;
    let tab = h.state().views.iter().position(|v| v.id == new).unwrap();
    h.state_mut().views[tab].go_to_page(5);
    h.run_steps(2);
    assert_eq!(overlay_pages(&h), Some((5, 5)));
    assert!(h.state_mut().apply_edit(&ctx, pdfcraft_engine::Edit::DeletePages { pages: vec![3, 4, 5] }));
    h.run_steps(3);
    assert_eq!(overlay_pages(&h), Some((2, 2)), "the new file's last page now");
    assert!(h.query_by_label_contains("drawings, Page 3 of 3").is_some());
    wait_for_overlay(&mut h);
    let old = h.state().compare.as_ref().unwrap().old;
    let old_tab = h.state().views.iter().position(|v| v.id == old).unwrap();
    h.state_mut().close_tab(old_tab);
    assert!(overlay_rendered(&h).is_none(), "nothing of the closed file is kept");
    h.run_steps(3);
    assert!(h.query_by_label("The pages to overlay aren't open.").is_some());
}

/// Picking a difference on the pages shown, with the overlay zoomed in elsewhere, brings the change
/// into view, also from split view's other pane.
#[test]
fn a_picked_difference_out_of_view_is_brought_into_it() {
    for split in [false, true] {
        picked_difference_comes_into_view(split);
    }
}

fn picked_difference_comes_into_view(split: bool) {
    let mut h = six_page_comparison();
    h.set_size(egui::vec2(1400.0, 1400.0));
    h.get_by_label("Overlay").click();
    h.run_steps(3);
    if split {
        let ctx = h.ctx.clone();
        let tab = h.state().active.unwrap();
        h.state_mut().split_tab(&ctx, tab, false);
        h.run_steps(3);
    }
    h.get_by_label_contains("Overlay of the old and new drawings").focus();
    h.run_steps(2);
    for key in [egui::Key::Plus; 8].into_iter().chain([egui::Key::ArrowDown; 20]) {
        h.key_press(key);
        h.run_steps(1);
    }
    // The words stand 60 to 100 points down the page.
    let seen = |h: &Harness<'_, PdfCraftApp>| {
        let ov = h.state().compare.as_ref().and_then(|c| c.overlay.as_ref()).unwrap();
        let height = h.get_by_label_contains("Overlay of the old and new drawings").rect().height() / ov.zoom().unwrap();
        ov.pan().y < 100.0 && ov.pan().y + height > 60.0
    };
    assert!(!seen(&h), "panned to the foot of the page");
    if split {
        h.state_mut().activate_place(Place::Second);
        h.run_steps(2);
    }
    h.get_all_by_label_contains("\"Old\" → \"New\"").next().unwrap().click();
    h.run_steps(3);
    assert_eq!(overlay_pages(&h), Some((0, 0)));
    assert!(seen(&h), "the change is in view (split view: {split})");
}

/// Picking a difference shows its own two pages, here one apart since the new file has a cover, and
/// what a render couldn't draw is said over the drawing.
#[test]
fn a_picked_difference_shows_its_own_pages_and_a_render_note_is_over_the_drawing() {
    let sheets = |texts: &[&str]| {
        let mut s = Session::new();
        let bytes = s.create_blank(300.0, 400.0, texts.len()).unwrap();
        let id = s.open("p.pdf", None, bytes, None).unwrap();
        for (page, text) in texts.iter().enumerate() {
            let text = pdfcraft_engine::AddedText { text: (*text).into(), rect: [20.0, 300.0, 280.0, 340.0], ..Default::default() };
            s.apply(id, pdfcraft_engine::Edit::AddText { page, text }).unwrap();
        }
        s.save_bytes(id).unwrap().to_vec()
    };
    let mut h = compared(
        sheets(&["Ground floor plan", "Roof plan with chimney", "Cellar plan"]),
        sheets(&["Cover", "Ground floor plan", "Roof plan with skylight", "Cellar plan"]),
    );
    // Tall enough for the list under the overlay's controls.
    h.set_size(egui::vec2(1400.0, 1400.0));
    h.get_by_label("Overlay").click();
    h.run_steps(3);
    assert_eq!(overlay_pages(&h), Some((0, 0)));
    let row = "\"chimney\" → \"skylight\"";
    h.get_all_by_label_contains(row).next().unwrap().click();
    h.run_steps(3);
    assert_eq!(overlay_pages(&h), Some((1, 2)), "the difference's own pages");
    wait_for_overlay(&mut h);
    h.state_mut().compare.as_mut().unwrap().overlay.as_mut().unwrap().render_note = Some("The roof couldn't be drawn".into());
    h.run_steps(3);
    let note = h.get_by_label("The roof couldn't be drawn").rect();
    let view = h.get_by_label_contains("Overlay of the old and new drawings").rect();
    assert!(note.max.y <= view.min.y, "over the drawing: {note:?} {view:?}");
}

/// The overlay's placement of the old sheet.
fn placement(h: &Harness<'_, PdfCraftApp>) -> pdfcraft_engine::overlay::Placement {
    h.state().compare.as_ref().and_then(|c| c.overlay.as_ref()).map(|o| o.placement).unwrap()
}

/// Two pairs of points clicked on the view align the sheets: here the new points sit 10 screen
/// points right of the old, so the old sheet moves right at the same size.
#[test]
fn two_pairs_of_clicked_points_align_the_overlay() {
    let mut h = six_page_comparison();
    h.get_by_label("Overlay").click();
    h.run_steps(3);
    h.get_by_label("Align by two points").click();
    h.run_steps(2);
    let c = h.get_by_label_contains("Overlay of the old and new drawings").rect().center();
    for at in [c + egui::vec2(-150.0, -100.0), c + egui::vec2(-140.0, -100.0), c + egui::vec2(150.0, 100.0), c + egui::vec2(160.0, 100.0)] {
        h.hover_at(at);
        h.run_steps(1);
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
        h.run_steps(1);
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
        h.run_steps(1);
    }
    let p = placement(&h);
    assert!((p.scale - 1.0).abs() < 1e-6 && p.offset[0] > 0.0 && p.offset[1].abs() < 1e-3, "{p:?}");
    // The render of the aligned sheets comes after; the alignment's result stays said.
    let note = |h: &Harness<'_, PdfCraftApp>| h.state().compare.as_ref().and_then(|c| c.overlay.as_ref()).and_then(|o| o.note.clone());
    let said = note(&h);
    assert!(said.is_some(), "the alignment says how it went");
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(50));
        h.run_steps(1);
    }
    assert_eq!(note(&h), said, "a render doesn't wipe the alignment's result");
    h.get_by_label("Reset alignment").click();
    h.run_steps(2);
    assert_eq!(placement(&h), pdfcraft_engine::overlay::Placement::default(), "Reset puts the sheets corner on corner");
}

/// By keyboard alone: with the view focused, Enter picks the point under the cross in its middle
/// and the arrows move the sheets under it, so each new point is the old one moved right.
#[test]
fn the_overlay_aligns_by_keyboard() {
    let mut h = six_page_comparison();
    h.get_by_label("Overlay").click();
    h.run_steps(3);
    let aligning = |h: &Harness<'_, PdfCraftApp>| h.state().compare.as_ref().and_then(|c| c.overlay.as_ref()).is_some_and(|o| o.is_aligning());
    h.get_by_label("Align by two points").click();
    h.run_steps(2);
    h.get_by_label_contains("Overlay of the old and new drawings").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(!aligning(&h), "Esc in the view stops the alignment");
    h.get_by_label("Align by two points").click();
    h.run_steps(2);
    h.get_by_label("Cancel alignment").focus();
    h.run_steps(1);
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(aligning(&h), "Esc on a panel control leaves the alignment under way");
    h.get_by_label_contains("Overlay of the old and new drawings").focus();
    h.run_steps(2);
    // Zoomed in, so the arrows have room to pan.
    for _ in 0..4 {
        h.key_press(egui::Key::Plus);
        h.run_steps(1);
    }
    for second in [false, true] {
        if second {
            h.key_press(egui::Key::ArrowDown);
            h.run_steps(1);
        }
        h.key_press(egui::Key::Enter);
        h.run_steps(1);
        h.key_press(egui::Key::ArrowRight);
        h.run_steps(1);
        h.key_press(egui::Key::Enter);
        h.run_steps(1);
    }
    assert!(!aligning(&h), "four picks finish the alignment");
    let p = placement(&h);
    assert!((p.scale - 1.0).abs() < 1e-6 && p.offset[0] > 0.0, "{p:?}");
}

/// The colours and strengths fold away at first, so the differences below them stay in view.
#[test]
fn the_overlays_colours_fold_away_above_the_differences() {
    let mut h = six_page_comparison();
    h.get_by_label("Overlay").click();
    h.run_steps(3);
    assert!(h.query_by_label("Old strength").is_none() && h.query_by_label("Treat grey lines as solid").is_none());
    let row = h.get_all_by_label_contains("\"Old\" → \"New\"").next().unwrap().rect();
    assert!(row.max.y < 900.0, "a difference is in view: {row:?}");
    h.get_by_role_and_label(Role::Button, "Colours and strength").click();
    h.run_steps(20);
    assert!(h.query_all_by_label("Old strength").next().is_some() && h.query_by_label("Treat grey lines as solid").is_some());
    for name in ["Old colour", "New colour"] {
        let _ = h.get_by_role_and_label(Role::Label, name);
    }
}

/// Each revision's Show and strength are its own: hiding the old leaves the new drawn, and the
/// strength a hidden revision had comes back with it.
#[test]
fn each_revision_of_the_overlay_shows_hides_and_fades_on_its_own() {
    let mut h = six_page_comparison();
    h.get_by_label("Overlay").click();
    h.run_steps(3);
    let drawn = |h: &Harness<'_, PdfCraftApp>| h.state().compare.as_ref().and_then(|c| c.overlay.as_ref()).map(|o| o.drawn_style()).unwrap();
    h.get_by_label("Show old").click();
    h.run_steps(2);
    let style = drawn(&h);
    assert!(style.old_opacity == 0.0 && style.new_opacity > 0.0, "the old is hidden, the new still drawn: {style:?}");
    h.get_by_label("Show old").click();
    h.run_steps(2);
    assert!(drawn(&h).old_opacity > 0.0, "shown again");
}
