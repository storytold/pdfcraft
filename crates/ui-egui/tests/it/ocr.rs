//! Scan & OCR ▸ Recognize text in the real shell (egui_kittest): the dialog, the run and its
//! result (skipped without the OCR models: `cargo xtask models`).

use std::sync::Arc;

use crate::support::AppHarness as _;
use craft::host::{InlineJobs, Picked, ScriptedFiles};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_engine::ocr::{OcrPage, OcrSettings, PlacedWord};
use pdfcraft_engine::{AddedText, Edit, Session, export};
use pdfcraft_ui_egui::PdfCraftApp;

/// The app on a host whose jobs run at once and whose pickers answer from `files`.
fn app_on(files: Arc<ScriptedFiles>) -> PdfCraftApp {
    crate::support::test_app(crate::support::host_with(Arc::new(InlineJobs), files))
}

/// Sets a field of the open dialog as the user editing that control would.
fn set_field(h: &mut Harness<'_, PdfCraftApp>, field: &str, value: serde_json::Value) {
    let ctx = h.ctx.clone();
    // PLAN: assumed `OpenDialog::id` and `DialogHost::open_dialogs`/`set_json_field` as listed in the framework's `DialogHost`.
    let id = h.state().dialogs.open_dialogs().first().expect("the dialog is open").id;
    h.state_mut().dialogs.set_json_field(&ctx, id, field, value).unwrap();
    h.run_steps(2);
}

/// Presses OK of the open Recognize Text dialog.
fn confirm_recognize(h: &mut Harness<'_, PdfCraftApp>) {
    let ctx = h.ctx.clone();
    assert!(h.state_mut().dialogs.confirm::<craft::ui::patterns::form_dialogs::HostedParamDialog>(&ctx), "OK was enabled");
    h.run_steps(3);
}

/// The text of the notice on screen.
fn notice(h: &Harness<'_, PdfCraftApp>) -> String {
    // PLAN: assumed `support::shown_notice(&Harness) -> Option<String>` (pdf-chrome-w9).
    crate::support::shown_notice(h).unwrap_or_default()
}

/// A one-page PDF that is only a picture of a sentence.
fn scan() -> Vec<u8> {
    let mut s = Session::new();
    let text = s.create_from_text("t", "Recognize these scanned words").unwrap();
    let id = s.open("text.pdf", None, text, None).unwrap();
    let png = export::Exporter::new(s.get(id).unwrap()).png(0, 150.0).unwrap();
    s.create_from_images(&[("scan.png".into(), png)]).unwrap().to_vec()
}

#[test]
fn recognize_text_dialog_adds_searchable_text() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = app_on(Arc::new(ScriptedFiles::new()));
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "scan.pdf", None, scan()).unwrap();
            app
        }
    });
    h.run_steps(4);
    assert!(h.execute("ocr.recognize"));
    h.run_steps(2);
    h.get_by_label("Document language");
    h.get_by_label("Output");
    if !pdfcraft_engine::ocr::available() {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    confirm_recognize(&mut h);
    h.run_steps(3);
    assert!(h.state().ocr_run.is_none(), "finished");
    let toast = notice(&h);
    assert!(toast.starts_with("Recognized ") && toast.contains("on 1 page"), "{toast}");
    let app = h.state();
    let id = app.active_ids().unwrap().1;
    assert_eq!(app.session.get(id).unwrap().can_undo(), Some("Recognize text"));
}

#[test]
fn recognize_text_in_multiple_files_writes_searchable_copies() {
    if !pdfcraft_engine::ocr::available() {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    let dir = std::env::temp_dir().join(format!("pdfcraft-ocr-ui-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // The folder pick is answered by the script; the copies are written through the host's files.
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![dir.clone()])]));
    let service = files.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = app_on(service);
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app
        }
    });
    h.run_steps(2);
    let ctx_h = h.ctx.clone();
    h.state_mut().use_files(&ctx_h, pdfcraft_ui_egui::FilePurpose::Ocr, vec![("one.pdf".into(), scan()), ("two.pdf".into(), scan())]);
    h.run_steps(4);
    assert!(h.state().ocr_batch.is_none(), "finished");
    let toast = notice(&h);
    assert!(toast.starts_with("Recognized ") && toast.ends_with("in 2 files"), "{toast}");
    for name in ["one.pdf", "two.pdf"] {
        let bytes = files.file(&dir.join(name)).expect("the copy was written");
        assert!(bytes.len() > scan().len(), "an incremental update was appended");
    }
}

/// #1028: "Also recognize pages that already have text" reads a picture on a page that has its own
/// text, without adding that text a second time.
#[test]
fn recognize_text_can_read_pictures_on_pages_with_text() {
    let hybrid = {
        let mut s = Session::new();
        let id = s.open("scan.pdf", None, std::sync::Arc::new(scan()), None).unwrap();
        let (w, h) = {
            let p = &s.get(id).unwrap().info.pages[0];
            (p.width as f64, p.height as f64)
        };
        let note =
            AddedText { rect: [w * 0.1, h * 0.75, w * 0.9, h * 0.85], text: "Invoice reference 4711".into(), size: 18.0, ..Default::default() };
        s.apply(id, Edit::AddText { page: 0, text: note }).unwrap();
        s.save_bytes(id).unwrap().to_vec()
    };
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = app_on(Arc::new(ScriptedFiles::new()));
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "hybrid.pdf", None, hybrid).unwrap();
            app
        }
    });
    h.run_steps(4);
    assert!(h.execute("ocr.recognize"));
    h.run_steps(2);
    assert!(h.state().ocr_draft.settings().skip_text_pages, "pages with text are skipped by default");
    // The draft takes the dialog's values when it is confirmed.
    set_field(&mut h, "skip_text_pages", serde_json::json!(false));
    if !pdfcraft_engine::ocr::available() {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    confirm_recognize(&mut h);
    h.run_steps(3);
    assert!(!h.state().ocr_draft.settings().skip_text_pages, "the confirmed choice reached the draft");
    assert!(h.state().ocr_run.is_none(), "finished");
    let toast = notice(&h);
    assert!(toast.starts_with("Recognized ") && toast.ends_with("on 1 page"), "{toast}");
    let app = h.state();
    let id = app.active_ids().unwrap().1;
    let doc = app.session.get(id).unwrap();
    assert_eq!(doc.can_undo(), Some("Recognize text"));
    let mut r = pdfcraft_render::PageRenderer::new(doc.bytes.clone(), Default::default());
    let text = r.render(pdfcraft_render::RenderRequest { page: 0, kind: pdfcraft_render::RequestKind::Text, scale: 1.0, ..Default::default() });
    let text = text.text.unwrap().plain_text().to_lowercase();
    assert_eq!((text.matches("invoice").count(), text.matches("scanned").count()), (1, 1), "{text}");
}

/// Edit text & images on a scanned page: an OCR word (invisible text over the scan) opens for
/// editing on a click, stays open when the pointer leaves it, and its editor hides the scanned
/// word instead of showing it through.
#[test]
fn an_ocr_word_opens_for_editing_and_stays_open() {
    use pdfcraft_engine::ocr::PlacedWord;
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "scan.pdf", None, scan()).unwrap();
            let id = app.views[0].id;
            let ph = app.session.get(id).unwrap().info.pages[0].height as f64;
            let words = vec![PlacedWord {
                text: "Recognize".into(),
                origin: [72.0, ph - 100.0],
                across: [80.0, 0.0],
                up: [0.0, 14.0],
                confidence: None,
                source: "ocrs".into(),
            }];
            app.session.apply(id, Edit::AddOcrText { page: 0, words }).unwrap();
            app.set_option(&egui::Context::default(), "zoom", "100").unwrap();
            assert!(app.execute(&egui::Context::default(), "edit.edit_text"));
            app
        }
    });
    crate::support::settle(&mut h);
    let (r, k) = {
        let app = h.state();
        let d = app.session.get(app.views[0].id).unwrap();
        assert!(d.text_blocks(0).first().is_some_and(|b| b.invisible));
        let r = app.views[0].page_screen_rect(0).unwrap();
        (r, r.width() / d.info.pages[0].width)
    };
    // The word, 100 pt from the top of the page.
    let p = r.min + egui::vec2(100.0, 93.0) * k;
    h.hover_at(p);
    h.run_steps(2);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
    }
    h.run_steps(4);
    let opened = |h: &Harness<'_, PdfCraftApp>| h.state().views[0].session.line_editor.as_ref().map(|e| e.text.clone());
    assert_eq!(opened(&h).as_deref(), Some("Recognize"));
    assert!(h.state().views[0].session.image_selection.is_none(), "the scan under the word isn't selected");
    h.hover_at(r.min + egui::vec2(300.0, 400.0) * k);
    h.run_steps(4);
    assert_eq!(opened(&h).as_deref(), Some("Recognize"), "moving the pointer away keeps the word open");
}

fn edit_harness(pdf: Vec<u8>) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = app_on(Arc::new(ScriptedFiles::new()));
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "doc.pdf", None, pdf).unwrap();
            app
        }
    });
    h.run_steps(4);
    h
}

/// Like Acrobat's "Converting scanned page to Editable Text and Images": turning Edit on for a
/// scanned page recognizes its words first (one undoable "Recognize text" step), once. Undoing it
/// is not undone again by the next frame.
#[test]
fn editing_a_scanned_page_recognizes_its_text_first_and_only_once() {
    if !pdfcraft_engine::ocr::available() {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    let mut h = edit_harness(scan());
    let id = h.state().active_ids().unwrap().1;
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), None, "nothing is recognized before Edit");
    assert!(h.execute("edit.edit_text"));
    h.run_steps(4);
    assert!(h.state().ocr_run.is_none(), "finished");
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), Some("Recognize text"));
    // Undo takes the text layer away and Edit does not put it back.
    let ctx = h.ctx.clone();
    h.state_mut().undo(&ctx);
    h.run_steps(4);
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), None);
    h.run_steps(4);
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), None, "recognized only once per page");
}

/// The Edit tab (its tool panel) turns Edit on without picking Edit text & images, and Acrobat's
/// conversion happens there too.
#[test]
fn the_edit_panel_recognizes_a_scanned_page_too() {
    if !pdfcraft_engine::ocr::available() {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    let mut h = edit_harness(scan());
    let id = h.state().active_ids().unwrap().1;
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), None);
    h.set_option("tool", "edit").unwrap();
    h.run_steps(4);
    assert!(h.state().ocr_run.is_none(), "finished");
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), Some("Recognize text"));
}

/// A scan with only a comment (a text box) over it is still a scan: Edit reads the picture. The
/// comment's own words are not read into the layer, and it counts as no page text.
#[test]
fn editing_a_scan_with_a_comment_over_it_recognizes_the_picture() {
    if !pdfcraft_engine::ocr::available() {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    let with_comment = {
        let mut s = Session::new();
        let id = s.open("scan.pdf", None, std::sync::Arc::new(scan()), None).unwrap();
        let (w, h) = {
            let p = &s.get(id).unwrap().info.pages[0];
            (p.width as f64, p.height as f64)
        };
        let shape = pdfcraft_engine::Shape::TextBox { rect: [w * 0.1, h * 0.75, w * 0.9, h * 0.85], font_size: 18.0 };
        let style = pdfcraft_engine::Style::default_for(&shape);
        let note = pdfcraft_engine::NewAnnotation { page: 0, shape, style, contents: "Invoice reference 4711".into(), author: "Test".into() };
        s.apply(id, Edit::AddAnnotation(note)).unwrap();
        s.save_bytes(id).unwrap().to_vec()
    };
    let mut h = edit_harness(with_comment);
    let id = h.state().active_ids().unwrap().1;
    assert!(h.execute("edit.edit_text"));
    h.run_steps(4);
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), Some("Recognize text"));
}

/// A born-digital page with a full-page background picture and real text (a flyer, a slide
/// export) must not change just because Edit is turned on (maintainer review of #1609).
#[test]
fn editing_a_page_with_text_over_a_background_picture_changes_nothing() {
    let hybrid = {
        let mut s = Session::new();
        let id = s.open("scan.pdf", None, std::sync::Arc::new(scan()), None).unwrap();
        let (w, h) = {
            let p = &s.get(id).unwrap().info.pages[0];
            (p.width as f64, p.height as f64)
        };
        let note =
            AddedText { rect: [w * 0.1, h * 0.75, w * 0.9, h * 0.85], text: "Invoice reference 4711".into(), size: 18.0, ..Default::default() };
        s.apply(id, Edit::AddText { page: 0, text: note }).unwrap();
        s.save_bytes(id).unwrap().to_vec()
    };
    let mut h = edit_harness(hybrid);
    let id = h.state().active_ids().unwrap().1;
    assert!(h.execute("edit.edit_text"));
    h.run_steps(6);
    assert!(h.state().ocr_run.is_none());
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), None, "nothing was recognized or marked modified");
    assert!(!h.state().session.get(id).unwrap().dirty, "the file is not marked modified");
    // And Edit says nothing about recognizing: no progress, no "0 words ... already had text".
    let toast = notice(&h);
    assert!(!toast.contains("ecogniz") && !toast.contains("already had text"), "{toast:?}");
}

/// A page that is not a scan when Edit looks at it is looked at again after the document changes:
/// adding a picture of text that covers it turns it into a scan, and Edit then reads it (and does
/// so once).
#[test]
fn a_page_that_becomes_a_scan_while_edit_is_on_is_recognized() {
    if !pdfcraft_engine::ocr::available() {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    let png = {
        let mut s = Session::new();
        let text = s.create_from_text("t", "Recognize these scanned words").unwrap();
        let id = s.open("text.pdf", None, text, None).unwrap();
        export::Exporter::new(s.get(id).unwrap()).png(0, 150.0).unwrap()
    };
    let blank = Session::new().create_blank(595.0, 842.0, 1).unwrap().to_vec();
    let mut h = edit_harness(blank);
    let id = h.state().active_ids().unwrap().1;
    assert!(h.execute("edit.edit_text"));
    h.run_steps(4);
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), None, "a blank page is no scan: nothing happened");
    // The same page, now with a picture of text over all of it.
    h.state_mut()
        .session
        .apply(id, Edit::AddImage { page: 0, rect: Some([0.0, 0.0, 595.0, 842.0]), name: "scan.png".into(), bytes: std::sync::Arc::new(png) })
        .unwrap();
    h.run_steps(6);
    assert!(h.state().ocr_run.is_none(), "finished");
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), Some("Recognize text"));
}

/// Edit changes the document only while the user is editing: not in Read mode (which leaves the Edit
/// tool picked), and not beneath a dialog. The page is recognized once those are gone.
#[test]
fn edit_recognizes_a_scan_only_outside_read_mode_and_beneath_no_dialog() {
    if !pdfcraft_engine::ocr::available() {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    let mut h = edit_harness(scan());
    let id = h.state().active_ids().unwrap().1;
    let undo = |h: &Harness<'static, PdfCraftApp>| -> Option<String> { h.state().session.get(id).unwrap().can_undo().map(String::from) };
    // Read mode with the Edit tool still picked.
    assert!(h.execute("edit.edit_text"));
    h.set_option("mode", "read").unwrap();
    h.run_steps(5);
    assert_eq!(undo(&h), None, "not in Read mode");
    // A dialog over the window.
    h.set_option("mode", "edit").unwrap();
    assert!(h.execute("tools.js_console"));
    h.run_steps(5);
    assert_eq!(undo(&h), None, "not beneath a dialog");
    // Both gone: it is read now.
    h.key_press(egui::Key::Escape);
    h.run_steps(5);
    assert_eq!(undo(&h).as_deref(), Some("Recognize text"));
}

/// A placed word the review can hold (its box sits where a real one would).
fn placed(text: &str, confidence: f32) -> PlacedWord {
    PlacedWord { text: text.into(), origin: [40.0, 40.0], across: [50.0, 0.0], up: [0.0, 12.0], confidence: Some(confidence), source: "ocrs".into() }
}

/// The OCR Verify screen (Scan & OCR ▸ Correct recognized text) in the real shell: every
/// control is live, the keyboard walks the uncertain words, the inspector removes and restores
/// through clicks, and Accept applies the review as one undoable step. The recognition is
/// loaded directly, so this runs without the OCR models.
#[test]
fn ocr_verify_screen_controls_keyboard_and_accept() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "scan.pdf", None, scan()).unwrap();
            app
        }
    });
    h.run_steps(4);
    assert!(h.execute("ocr.correct"));
    h.run_steps(3);
    // The screen's controls are all present (no dead controls).
    h.get_by_label("Run OCR");
    h.get_by_label("Reject");
    h.get_by_label("Next uncertain");
    h.get_by_label("Previous uncertain");
    h.get_by_label("Page verified");
    h.get_by_label("Exit");
    use pdfcraft_ui_egui::Phase;
    assert_eq!(h.state().ocr_verify.phase, Phase::Idle);
    // The guards hold in the real UI: Reject outside ReviewReady is ignored, not acted on.
    h.get_by_label("Reject").click();
    h.run_steps(2);
    assert_eq!(h.state().ocr_verify.phase, Phase::Idle);
    // A recognition result, as the worker would deliver it.
    {
        let app = h.state_mut();
        let id = app.active_ids().unwrap().1;
        let job = app.session.ocr_job(id, &[0], OcrSettings::default()).unwrap();
        let page =
            OcrPage { already_on_page: 0, page: 0, words: vec![placed("Helo", 40.0), placed("wrold", 95.0)], skipped: None, notes: Vec::new() };
        app.ocr_verify.load(id, job.guard.clone(), vec![page]);
    }
    h.run_steps(3);
    assert_eq!(h.state().ocr_verify.phase, Phase::ReviewReady);
    // F8 walks to the Low-band word; the inspector shows it.
    h.key_press(egui::Key::F8);
    h.run_steps(2);
    assert_eq!(h.state().ocr_verify.selected, Some((0, 0)));
    h.get_by_label("Remove").click();
    h.run_steps(2);
    assert!(h.state().ocr_verify.is_removed((0, 0)), "Remove strikes the word out");
    h.get_by_label("Restore").click();
    h.run_steps(2);
    assert!(!h.state().ocr_verify.is_removed((0, 0)), "Restore brings it back");
    // Ctrl+T marks the page reviewed (the checkbox flips).
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::T);
    h.run_steps(2);
    assert!(h.state().ocr_verify.review.verified_pages.contains(&0), "Ctrl+T marks the page verified");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::T);
    h.run_steps(2);
    assert!(!h.state().ocr_verify.review.verified_pages.contains(&0));
    // Accept applies the whole review as ONE undoable step on the open document.
    h.get_by_label("Accept").click();
    h.run_steps(3);
    assert_eq!(h.state().ocr_verify.phase, Phase::Idle, "a successful accept ends the review");
    let app = h.state();
    let id = app.active_ids().unwrap().1;
    assert_eq!(app.session.get(id).unwrap().can_undo(), Some("Recognize text"));
    let toast = notice(&h);
    assert!(toast.contains("one undoable step"), "{toast}");
}

/// F8 with nothing to review is a no-op: the walk never invents a selection. The recognition is
/// loaded directly (no models needed).
#[test]
fn ocr_verify_screen_empty_walk() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.open_bytes(&egui::Context::default(), "scan.pdf", None, scan()).unwrap();
            app
        }
    });
    h.run_steps(4);
    assert!(h.execute("ocr.correct"));
    h.run_steps(3);
    {
        let app = h.state_mut();
        let id = app.active_ids().unwrap().1;
        let job = app.session.ocr_job(id, &[0], OcrSettings::default()).unwrap();
        let page = OcrPage { already_on_page: 0, page: 0, words: vec![placed("Fine", 95.0)], skipped: None, notes: Vec::new() };
        app.ocr_verify.load(id, job.guard.clone(), vec![page]);
    }
    h.run_steps(3);
    // Nothing asks for review: F8 selects nothing instead of wrapping into an error.
    h.key_press(egui::Key::F8);
    h.run_steps(2);
    assert_eq!(h.state().ocr_verify.selected, None);
}

/// A 612 × 792 pt scan as some scanners save a searchable PDF: one Form XObject draws the page
/// picture (paper with a dark bar where the word is) and the word recognized there, "Recognized"
/// as invisible text at 12 pt from (72, 700). `with_words: false` leaves the word out; `note`
/// adds a visible page paragraph, "Typed note" at 12 pt from (72, 400), outside the group.
fn grouped_scan(with_words: bool, note: bool) -> Vec<u8> {
    let (w, h) = (153usize, 198usize);
    let mut paper = vec![235u8; w * h];
    for row in &mut paper.chunks_mut(w).skip(20).take(3) {
        row[18..38].fill(30);
    }
    let words = if with_words { "BT 3 Tr /F1 12 Tf 72 700 Td (Recognized) Tj ET\n" } else { "" };
    let note = if note { "BT /F1 12 Tf 72 400 Td (Typed note) Tj ET\n" } else { "" };
    pdfcraft_testkit::Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /XObject << /Fm0 5 0 R >> /Font << /F1 7 0 R >> >> >>")
        .stream("", format!("/Fm0 Do\n{note}"))
        .stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 612 792] /Resources << /XObject << /Im0 6 0 R >> /Font << /F1 7 0 R >> >>",
            format!("q 612 0 0 792 0 0 cm /Im0 Do Q\n{words}"),
        )
        .stream(&format!("/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceGray /BitsPerComponent 8"), paper)
        .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>")
        .build()
}

/// Where the word and the paper of [`grouped_scan`] are, and its note: page points from the top left.
const WORD: egui::Vec2 = egui::vec2(100.0, 88.0);
const PAPER: egui::Vec2 = egui::vec2(300.0, 500.0);
const NOTE: egui::Vec2 = egui::vec2(90.0, 388.0);

/// The app on `pdf` with Add text picked.
fn add_text_on(pdf: Vec<u8>) -> Harness<'static, PdfCraftApp> {
    let mut h = edit_harness(pdf);
    h.set_option("zoom", "100").unwrap();
    h.set_option("quick", "add-text").unwrap();
    crate::support::settle(&mut h);
    h
}

/// A click at `at` (points from the top left) on the first page.
fn click_page(h: &mut Harness<'static, PdfCraftApp>, at: egui::Vec2) {
    click_on(h, 0, at);
}

/// A click at `at` (points from the top left) on `page`.
fn click_on(h: &mut Harness<'static, PdfCraftApp>, page: usize, at: egui::Vec2) {
    let p = {
        let app = h.state();
        let r = app.views[0].page_screen_rect(page).unwrap();
        r.min + at * (r.width() / app.session.get(app.views[0].id).unwrap().info.pages[page].width)
    };
    click_at(h, p);
}

fn click_at(h: &mut Harness<'static, PdfCraftApp>, p: egui::Pos2) {
    h.hover_at(p);
    h.run_steps(2);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
    }
    h.run_steps(6);
}

fn opened(h: &Harness<'static, PdfCraftApp>) -> Option<String> {
    h.state().views[0].session.line_editor.as_ref().map(|e| e.text.clone())
}

/// Add text on a recognized word of a scan grouped with its words opens the word for editing,
/// as it does where the words are not grouped, instead of starting a new box over it. The page
/// is prepared in one undoable step.
#[test]
fn add_text_opens_a_recognized_word_grouped_with_its_scan() {
    let mut h = add_text_on(grouped_scan(true, false));
    click_page(&mut h, WORD);
    assert_eq!(opened(&h).as_deref(), Some("Recognized"));
    let app = h.state();
    assert!(app.views[0].session.content.draft.is_none(), "no new box over the word");
    let doc = app.session.get(app.views[0].id).unwrap();
    assert_eq!((doc.can_undo(), doc.undo_depth()), (Some("Prepare grouped text"), 1));
}

/// Add text on the paper of that scan prepares the page (a click anywhere on the group does)
/// and starts a new box where it was clicked.
#[test]
fn add_text_on_the_paper_of_a_grouped_scan_starts_a_box_there() {
    let mut h = add_text_on(grouped_scan(true, false));
    click_page(&mut h, PAPER);
    let app = h.state();
    assert!(app.views[0].session.line_editor.is_none());
    let draft = app.views[0].session.content.draft.as_ref().expect("a new box");
    // 500 pt from the top is 292 pt from the bottom: the box's baseline is at the click.
    assert!((draft.rect[0] - 300.0).abs() < 1.0 && (draft.rect[3] - 292.0).abs() < 1.0, "{:?}", draft.rect);
    assert_eq!(app.session.get(app.views[0].id).unwrap().can_undo(), Some("Prepare grouped text"));
}

/// Add text on grouped artwork without text starts a box and prepares nothing.
#[test]
fn add_text_on_a_group_without_text_starts_a_box_and_changes_nothing() {
    let mut h = add_text_on(grouped_scan(false, false));
    click_page(&mut h, WORD);
    let app = h.state();
    assert!(app.views[0].session.content.draft.is_some(), "a new box");
    assert_eq!(app.session.get(app.views[0].id).unwrap().can_undo(), None, "nothing was prepared");
}

/// With a paragraph open, Add text's first click on grouped text closes it and starts no box over
/// the word; the next click opens the word.
#[test]
fn add_text_on_grouped_text_with_a_paragraph_open_closes_it_first() {
    let mut h = add_text_on(grouped_scan(true, true));
    click_page(&mut h, NOTE);
    assert_eq!(opened(&h).as_deref(), Some("Typed note"));
    click_page(&mut h, WORD);
    assert_eq!(opened(&h), None, "the paragraph closed");
    assert!(h.state().views[0].session.content.draft.is_none(), "no box over the word");
    click_page(&mut h, WORD);
    assert_eq!(opened(&h).as_deref(), Some("Recognized"));
}

/// Two pages: "Typed note" at 12 pt from (72, 400) on the first; on the second, blank but for a Form
/// XObject with the invisible word "Recognized" at 12 pt from (72, 700).
fn note_then_grouped_word() -> Vec<u8> {
    pdfcraft_testkit::Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R /Resources << /Font << /F1 7 0 R >> >> >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 6 0 R /Resources << /XObject << /Fm0 8 0 R >> /Font << /F1 7 0 R >> >> >>")
        .stream("", "BT /F1 12 Tf 72 400 Td (Typed note) Tj ET\n")
        .stream("", "/Fm0 Do\n")
        .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>")
        .stream(
            "/Type /XObject /Subtype /Form /BBox [60 690 200 720] /Resources << /Font << /F1 7 0 R >> >>",
            "BT 3 Tr /F1 12 Tf 72 700 Td (Recognized) Tj ET\n",
        )
        .build()
}

fn show_page(h: &mut Harness<'static, PdfCraftApp>, page: usize) {
    h.state_mut().views[0].go_to_page(page);
    crate::support::settle(h);
}

fn type_text(h: &mut Harness<'static, PdfCraftApp>, text: &str) {
    h.event(egui::Event::Text(text.into()));
    h.run_steps(3);
}

/// With a paragraph open but scrolled out of view, where its editor sees no press, the first click
/// closes it with its typing kept, rather than being taken for nothing each time.
#[test]
fn add_text_on_grouped_text_closes_a_paragraph_out_of_view() {
    let mut h = add_text_on(note_then_grouped_word());
    click_page(&mut h, NOTE);
    type_text(&mut h, "X");
    let typed = opened(&h).expect("the note is open");
    assert_ne!(typed, "Typed note");
    show_page(&mut h, 1);
    assert_eq!(opened(&h).as_ref(), Some(&typed), "still open, out of view");
    click_on(&mut h, 1, WORD);
    assert_eq!(opened(&h), None, "the paragraph closed");
    let app = h.state();
    assert!(app.views[0].session.content.draft.is_none(), "no box over the word");
    let doc = app.session.get(app.views[0].id).unwrap();
    assert_eq!(doc.undo_depth(), 1, "its typing is kept, in one step");
    assert_eq!(doc.text_blocks(0)[0].text, typed);
    click_on(&mut h, 1, WORD);
    assert_eq!(opened(&h).as_deref(), Some("Recognized"));
}

/// With a box being typed, Add text's first click on grouped text keeps the typing and starts no box
/// over the word; the next click opens the word.
#[test]
fn add_text_on_grouped_text_with_a_box_being_typed_keeps_it_first() {
    let mut h = add_text_on(note_then_grouped_word());
    show_page(&mut h, 1);
    click_on(&mut h, 1, PAPER);
    type_text(&mut h, "Typed");
    click_on(&mut h, 1, WORD);
    {
        let app = h.state();
        assert!(app.views[0].session.content.draft.is_none(), "no box over the word");
        let added = app.session.get(app.views[0].id).unwrap().added();
        assert!(
            matches!(added, [a] if matches!(&a.content, pdfcraft_engine::AddedContent::Text(t) if t.text == "Typed")),
            "the typing is on the page: {added:?}"
        );
    }
    assert_eq!(opened(&h), None, "this click only keeps the typing");
    click_on(&mut h, 1, WORD);
    assert_eq!(opened(&h).as_deref(), Some("Recognized"));
}

/// A paragraph out of view and a box being typed at once: each click on grouped text settles one of
/// them, and the typing in both is kept.
#[test]
fn add_text_on_grouped_text_keeps_a_typed_box_and_a_paragraph_out_of_view() {
    let mut h = add_text_on(note_then_grouped_word());
    click_page(&mut h, NOTE);
    type_text(&mut h, "X");
    let note = opened(&h).expect("the note is open");
    show_page(&mut h, 1);
    click_on(&mut h, 1, PAPER);
    type_text(&mut h, "Typed");
    click_on(&mut h, 1, WORD);
    assert_eq!(opened(&h).as_ref(), Some(&note), "the box is kept first");
    click_on(&mut h, 1, WORD);
    assert_eq!(opened(&h), None, "then the paragraph closes");
    {
        let app = h.state();
        let doc = app.session.get(app.views[0].id).unwrap();
        assert_eq!(doc.text_blocks(0)[0].text, note);
        assert!(matches!(doc.added(), [a] if matches!(&a.content, pdfcraft_engine::AddedContent::Text(t) if t.text == "Typed")), "{:?}", doc.added());
    }
    click_on(&mut h, 1, WORD);
    assert_eq!(opened(&h).as_deref(), Some("Recognized"));
}

/// A last character typed in the same frame as the click on grouped text is in the paragraph that
/// click closes.
#[test]
fn add_text_on_grouped_text_keeps_a_character_typed_with_the_click() {
    let mut h = add_text_on(grouped_scan(true, true));
    click_page(&mut h, NOTE);
    let before = opened(&h).expect("the note is open");
    let r = h.state().views[0].page_screen_rect(0).unwrap();
    let pos = r.min + WORD * (r.width() / 612.0);
    h.hover_at(pos);
    h.run_steps(2);
    let press = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
    h.input_mut().events.extend([egui::Event::Text("X".into()), press(true)]);
    h.step();
    h.event(press(false));
    h.run_steps(6);
    assert_eq!(opened(&h), None, "the paragraph closed");
    let app = h.state();
    let blocks = app.session.get(app.views[0].id).unwrap().text_blocks(0);
    assert!(
        blocks.iter().any(|b| b.text.contains('X') && b.text.len() == before.len() + 1),
        "{:?}",
        blocks.iter().map(|b| &b.text).collect::<Vec<_>>()
    );
}

/// In a turned view the click reaches the word where it is shown.
#[test]
fn add_text_opens_a_grouped_word_in_a_turned_view() {
    // The word's place on the page as shown, 612 x 792 pt turned clockwise by each angle.
    for (rotation, shown, width) in [
        (90, egui::vec2(792.0 - WORD.y, WORD.x), 792.0),
        (180, egui::vec2(612.0 - WORD.x, 792.0 - WORD.y), 612.0),
        (270, egui::vec2(WORD.y, 612.0 - WORD.x), 792.0),
    ] {
        let mut h = add_text_on(grouped_scan(true, false));
        h.set_option("zoom", "50").unwrap();
        h.state_mut().views[0].view.rotation = rotation;
        crate::support::settle(&mut h);
        let r = h.state().views[0].page_screen_rect(0).unwrap();
        click_at(&mut h, r.min + shown * (r.width() / width));
        assert_eq!(opened(&h).as_deref(), Some("Recognized"), "turned {rotation}");
        assert!(h.state().views[0].session.content.draft.is_none(), "no new box over the word, turned {rotation}");
    }
}
