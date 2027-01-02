//! Edit a PDF ▸ Add content in the real shell (egui_kittest): type text onto a page, move it,
//! restyle it from the panel, add an image, delete with the keyboard.

use craft::pages::ui::view::GoTo;
use egui::{Pos2, pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use pdfcraft_ui_egui::{PdfCraftApp, QuickTool};

use crate::gpu;
use crate::support::AppHarness as _;

fn harness() -> Harness<'static, PdfCraftApp> {
    harness_with_step_dt(0.25)
}

fn harness_with_step_dt(step_dt: f32) -> Harness<'static, PdfCraftApp> {
    harness_bytes_with_step_dt(include_bytes!("../data/form.pdf").to_vec(), step_dt)
}

fn harness_bytes(bytes: Vec<u8>) -> Harness<'static, PdfCraftApp> {
    harness_bytes_with_step_dt(bytes, 0.25)
}

fn harness_bytes_with_step_dt(bytes: Vec<u8>, step_dt: f32) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_step_dt(step_dt).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "form.pdf", None, bytes.clone()).unwrap();
            app.set_option(&egui::Context::default(), "zoom", "150").unwrap();
            app
        }
    });
    crate::support::settle(&mut h);
    h
}

/// [`harness`] whose jobs, the page renders among them, wait until the test runs them; the pages are rendered once
/// before it returns.
fn held_harness() -> (Harness<'static, PdfCraftApp>, std::sync::Arc<craft::host::ManualJobs>) {
    held_harness_bytes(include_bytes!("../data/form.pdf").to_vec())
}

fn held_harness_bytes(bytes: Vec<u8>) -> (Harness<'static, PdfCraftApp>, std::sync::Arc<craft::host::ManualJobs>) {
    let (app, jobs) = crate::control::app_with_manual_jobs();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_step_dt(0.25).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = app;
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "form.pdf", None, bytes.clone()).unwrap();
            app.set_option(&egui::Context::default(), "zoom", "150").unwrap();
            app
        }
    });
    crate::support::settle_held(&mut h, &jobs);
    (h, jobs)
}

fn at(h: &Harness<'static, PdfCraftApp>, x: f32, y: f32) -> Pos2 {
    let r = h.state().views[0].page_screen_rect(0).expect("on screen");
    let k = r.width() / 300.0;
    r.min + egui::vec2(x * k, y * k)
}

fn click(h: &mut Harness<'static, PdfCraftApp>, p: Pos2) {
    h.hover_at(p);
    h.run_steps(1);
    h.drag_at(p);
    h.run_steps(1);
    h.drop_at(p);
    h.run_steps(3);
}

fn added(h: &Harness<'static, PdfCraftApp>) -> Vec<pdfcraft_engine::Added> {
    let s = h.state();
    s.session.get(s.views[0].id).unwrap().added().to_vec()
}

/// A click whose press and release arrive in the same frame, as a quick real mouse click does.
fn quick_click(h: &mut Harness<'static, PdfCraftApp>, p: Pos2) {
    h.hover_at(p);
    h.run_steps(1);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
    }
    h.run_steps(3);
}

fn texts(h: &Harness<'static, PdfCraftApp>) -> Vec<String> {
    added(h)
        .into_iter()
        .filter_map(|a| match a.content {
            pdfcraft_engine::AddedContent::Text(t) => Some(t.text),
            _ => None,
        })
        .collect()
}

#[test]
fn text_tool_drafts_grow_for_latin_and_arabic() {
    let _gpu = gpu();
    for text in ["Wide words ".repeat(8), "سلام عليكم ".repeat(8)] {
        if crate::support::skip_without_glyphs("text_tool_drafts_grow_for_latin_and_arabic", "en", &text) {
            continue;
        }
        let mut h = harness();
        assert!(h.execute("edit.text"));
        h.run_steps(2);
        let point = at(&h, 40.0, 300.0);
        click(&mut h, point);
        let before = h.state().views[0].session.content.draft.as_ref().unwrap().rect;
        h.event(egui::Event::Text(text.clone()));
        h.run_steps(4);
        let draft = h.state().views[0].session.content.draft.as_ref().unwrap();
        assert!(draft.rect[2] - draft.rect[0] > before[2] - before[0] + 10.0, "the editor grows before wrapping: {}", text);
        assert!(draft.rect[2] <= 300.0 && draft.rect[1] < before[1], "the frame stays on the page and grows vertically");
        if let Ok(dir) = std::env::var("PDFCRAFT_SHOTS") {
            let language = if text.starts_with("Wide") { "latin" } else { "arabic" };
            h.render().unwrap().save(format!("{dir}/growing-{language}-text.png")).unwrap();
        }
        h.get_by_label("Done adding text").click();
        h.run_steps(3);
        if text.starts_with("سلام") && pdfcraft_fonts::document_arabic_font().is_none() {
            assert!(h.state().views[0].session.content.draft.is_some(), "without a document font the draft remains available");
            assert!(added(&h).is_empty());
            continue;
        }
        let pdfcraft_engine::AddedContent::Text(saved) = &added(&h)[0].content else { panic!() };
        assert_eq!(saved.text, text.trim_end());
        assert!(saved.rect[2] - saved.rect[0] > before[2] - before[0] + 10.0, "Save uses the grown width");
    }
}

#[test]
fn text_tool_single_click_retypes_added_text_without_another_item() {
    for command in ["edit.text", "edit.edit_text"] {
        for (original, replacement) in [("Original", "Replacement"), ("سلام", "سلام عليكم ورحمة الله")] {
            if original == "سلام" && pdfcraft_fonts::document_arabic_font().is_none() {
                continue;
            }
            let mut h = harness();
            let ctx_h = h.ctx.clone();
            assert!(h.state_mut().apply_edit(
                &ctx_h,
                pdfcraft_engine::Edit::AddText {
                    page: 0,
                    text: pdfcraft_engine::AddedText { rect: [40.0, 195.0, 140.0, 210.0], text: original.into(), ..Default::default() },
                }
            ));
            assert!(h.execute(command));
            h.run_steps(3);
            let point = at(&h, 45.0, 195.0);
            click(&mut h, point);
            let draft = h.state().views[0].session.content.draft.as_ref().expect("one click edits the existing item");
            assert_eq!(draft.index, Some(0));
            assert_eq!(draft.text, original);
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            h.event(egui::Event::Text(replacement.into()));
            h.run_steps(3);
            h.get_by_label("Done adding text").click();
            h.run_steps(3);
            assert_eq!(texts(&h), [replacement]);
            let state = h.state();
            let bytes = state.session.save_bytes(state.views[0].id).unwrap();
            let mut reopened = pdfcraft_engine::Session::new();
            let id = reopened.open("again.pdf", None, bytes, None).unwrap();
            assert_eq!(reopened.get(id).unwrap().added().len(), 1);
            let pdfcraft_engine::AddedContent::Text(text) = &reopened.get(id).unwrap().added()[0].content else { panic!() };
            assert_eq!(text.text, replacement);
        }
    }
}

#[test]
fn text_tool_deleting_a_draft_hides_the_old_added_glyphs_and_cancel_restores_them() {
    let _gpu = gpu();
    let mut h = harness();
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(
        &ctx_h,
        pdfcraft_engine::Edit::AddText {
            page: 0,
            text: pdfcraft_engine::AddedText { rect: [40.0, 195.0, 240.0, 220.0], text: "Original glyphs".into(), size: 18.0, ..Default::default() },
        }
    ));
    let bytes = h.state().session.get(h.state().views[0].id).unwrap().bytes.clone();
    assert!(h.execute("edit.edit_text"));
    h.run_steps(3);
    let point = at(&h, 45.0, 185.0);
    click(&mut h, point);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.key_press(egui::Key::Backspace);
    crate::support::settle(&mut h);
    assert!(h.state().views[0].session.content.draft.as_ref().unwrap().text.is_empty());
    let shot = h.render().unwrap();
    for x in 105..140 {
        for y in 185..197 {
            let pixel = at(&h, x as f32, y as f32);
            let [r, g, b, a] = shot.get_pixel(pixel.x as u32, pixel.y as u32).0;
            assert!(r > 200 && g > 200 && b > 200 && a == 255, "old glyph ink remains at {x},{y}: {r},{g},{b},{a}");
        }
    }
    if let Ok(dir) = std::env::var("PDFCRAFT_SHOTS") {
        shot.save(format!("{dir}/cleared-added-text.png")).unwrap();
    }
    assert_eq!(h.state().session.get(h.state().views[0].id).unwrap().bytes, bytes, "previewing does not edit the document");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(texts(&h), ["Original glyphs"]);
    assert!(h.state().views[0].session.content.draft.is_none());
}

#[test]
fn clicking_elsewhere_keeps_the_text_and_starts_a_new_box() {
    // #74: a click elsewhere on the page threw away the text being typed and opened a new box.
    let mut h = harness();
    assert!(h.execute("edit.text"));
    h.run_steps(2);
    let p = at(&h, 40.0, 100.0);
    click(&mut h, p);
    h.event(egui::Event::Text("First".into()));
    h.run_steps(2);
    // A slow click (press and release in different frames)…
    let p = at(&h, 40.0, 200.0);
    click(&mut h, p);
    assert_eq!(texts(&h), ["First"]);
    assert!(h.state().views[0].session.content.draft.is_some(), "a new box opened");
    assert_eq!(h.state().quick_tool, QuickTool::AddText, "still adding text");
    h.event(egui::Event::Text("Second".into()));
    h.run_steps(2);
    // …and a quick one (both in one frame, as a real mouse click usually arrives).
    let p = at(&h, 40.0, 300.0);
    quick_click(&mut h, p);
    assert_eq!(texts(&h), ["First", "Second"]);
    // Discard throws away only the box being typed.
    h.event(egui::Event::Text("Third".into()));
    h.run_steps(2);
    h.get_by_label("Discard this text (Esc)").click();
    h.run_steps(3);
    assert_eq!(texts(&h), ["First", "Second"]);
    assert!(h.state().views[0].session.content.draft.is_none());
}

#[test]
fn choosing_another_tool_keeps_the_text_being_typed() {
    // Picking Select from the toolbar left the box open: the document stayed unmodified, with
    // nothing to undo, until a click on the page or a save applied the text.
    let mut h = harness();
    assert!(h.execute("edit.text"));
    h.run_steps(2);
    let p = at(&h, 40.0, 100.0);
    click(&mut h, p);
    h.event(egui::Event::Text("Typed".into()));
    h.run_steps(2);
    assert!(h.execute("view.select_tool"));
    h.run_steps(3);
    assert_eq!(texts(&h), ["Typed"]);
    assert!(h.state().views[0].session.content.draft.is_none(), "the box closed");
    let s = h.state();
    let doc = s.session.get(s.views[0].id).unwrap();
    assert!(doc.dirty, "the document is modified");
    assert!(doc.can_undo().is_some(), "the text is one undo step");
}

/// Text the document refuses is not lost when another tool is chosen: Add text stays up, so the
/// text stays on screen with the reason, as a click elsewhere on the page leaves it.
#[test]
fn choosing_another_tool_over_refused_text_keeps_add_text_up() {
    let mut h = harness();
    assert!(h.execute("edit.text"));
    h.run_steps(2);
    // The document has one page, so text for a tenth page is refused.
    let draft = pdfcraft_ui_egui::TextDraft::new(9, None, [20.0, 200.0, 220.0, 220.0], "Typed".into(), Default::default());
    h.state_mut().views[0].session.content.draft = Some(draft);
    h.run_steps(2);
    assert!(h.execute("view.select_tool"));
    h.run_steps(3);
    assert_eq!(h.state().quick_tool, QuickTool::AddText, "the tool stays up over text it can't apply");
    let draft = h.state().views[0].session.content.draft.as_ref().map(|d| d.text.clone());
    assert_eq!(draft.as_deref(), Some("Typed"), "the typed text is kept");
    assert!(texts(&h).is_empty(), "nothing was written to the page");
}

/// Entering Read mode over refused text keeps the text but not the tool: Read mode keeps every
/// tool down.
#[test]
fn read_mode_over_refused_text_keeps_the_text_and_puts_add_text_down() {
    let mut h = harness();
    assert!(h.execute("edit.text"));
    h.run_steps(2);
    let draft = pdfcraft_ui_egui::TextDraft::new(9, None, [20.0, 200.0, 220.0, 220.0], "Typed".into(), Default::default());
    h.state_mut().views[0].session.content.draft = Some(draft);
    h.run_steps(2);
    assert!(h.execute("view.read_mode"));
    h.run_steps(3);
    assert_eq!(h.state().mode, pdfcraft_ui_egui::Mode::Read);
    assert_eq!(h.state().quick_tool, QuickTool::Select, "no tool stays up in Read mode");
    let draft = h.state().views[0].session.content.draft.as_ref().map(|d| d.text.clone());
    assert_eq!(draft.as_deref(), Some("Typed"), "the typed text is kept");
    assert!(texts(&h).is_empty(), "nothing was written to the page");
}

/// #4863: the quick bar's pin keeps Add text selected after Done, so the next click starts another
/// box; with the pin off, Done goes back to Select.
#[test]
fn the_pin_keeps_add_text_selected_after_done() {
    let _gpu = gpu();
    let mut h = harness();
    assert!(h.execute("edit.text"));
    h.run_steps(2);
    // The same button the comment tools have, shared with them.
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Keep tool selected").click();
    h.run_steps(3);
    assert!(h.state().comment_prefs.pinned);
    assert_eq!(
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Keep tool selected").accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::True)
    );
    for (i, word) in ["First", "Second"].into_iter().enumerate() {
        let p = at(&h, 40.0, 300.0 - 60.0 * i as f32);
        click(&mut h, p);
        assert!(h.state().views[0].session.content.draft.is_some(), "{word}: the editor opened");
        h.input_mut().events.push(egui::Event::Text(word.into()));
        h.run_steps(2);
        h.get_by_label("Done adding text").click();
        h.run_steps(3);
        assert_eq!(h.state().quick_tool, QuickTool::AddText, "{word}: still adding text");
    }
    assert_eq!(texts(&h), ["First", "Second"]);
    // Unpinned, Done goes back to selecting.
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Keep tool selected").click();
    h.run_steps(3);
    assert!(!h.state().comment_prefs.pinned);
    let p = at(&h, 40.0, 120.0);
    click(&mut h, p);
    h.input_mut().events.push(egui::Event::Text("Third".into()));
    h.run_steps(2);
    h.get_by_label("Done adding text").click();
    h.run_steps(3);
    assert_eq!(h.state().quick_tool, QuickTool::Select);
    assert_eq!(texts(&h), ["First", "Second", "Third"]);
}

#[test]
fn typing_moving_styling_and_deleting_added_content() {
    let mut h = harness();
    assert!(h.execute("edit.text"));
    h.run_steps(2);
    assert!(h.query_all_by_label("Edit a PDF").next().is_some(), "the panel is titled");
    let p = at(&h, 40.0, 300.0);
    click(&mut h, p);
    assert!(h.state().views[0].session.content.draft.is_some(), "the editor opened");
    h.event(egui::Event::Text("Reviewed".into()));
    h.run_steps(2);
    // Done keeps the text and goes back to Select, with the new text selected.
    h.get_by_label("Done adding text").click();
    h.run_steps(3);
    let a = added(&h);
    assert_eq!(a.len(), 1);
    let pdfcraft_engine::AddedContent::Text(t) = &a[0].content else { panic!() };
    assert_eq!(t.text, "Reviewed");
    assert_eq!(h.state().quick_tool, QuickTool::Select);
    h.run_steps(2);
    assert_eq!(h.state().views[0].session.content.selected, Some((0, 0)), "the new text is selected");
    // Bold from the Format panel: one undoable change.
    h.get_by_label("Bold").click();
    h.run_steps(3);

    let pdfcraft_engine::AddedContent::Text(t) = &added(&h)[0].content else { panic!() };
    assert!(t.bold);
    {
        let s = h.state();
        assert_eq!(s.session.get(s.views[0].id).unwrap().can_undo(), Some("Edit content"));
    }
    // Delete.
    h.key_press(egui::Key::Delete);
    h.run_steps(3);
    assert!(added(&h).is_empty());
    // An image lands in the middle of the page, selected.
    let img = craft_image_codecs::Image::from_u8(30, 20, craft_image_codecs::ChannelLayout::Rgb, vec![90u8; 1800]).unwrap();
    let png = craft_image_codecs::encode(&img, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default()).unwrap();
    let ctx_h = h.ctx.clone();
    h.state_mut().add_image(&ctx_h, "logo.png".into(), png);
    h.run_steps(3);
    let a = added(&h);
    assert_eq!(a.len(), 1);
    assert_eq!(a[0].content.rect(), [135.0, 190.0, 165.0, 210.0]);
    assert_eq!(h.state().views[0].session.content.selected, Some((0, 0)));
    // Edit image: rotate clockwise turns the box around its centre.
    h.get_by_label("Rotate clockwise").click();
    h.run_steps(3);
    let a = added(&h);
    let pdfcraft_engine::AddedContent::Image(img) = &a[0].content else { panic!() };
    assert_eq!((img.rotation, img.rect), (3, [140.0, 185.0, 160.0, 215.0]));
    h.get_by_label("Flip horizontal").click();
    h.run_steps(3);
    let pdfcraft_engine::AddedContent::Image(img) = &added(&h)[0].content else { panic!() };
    assert!(img.flip_h);
}

/// #2494: ⌘V / Ctrl+V with a picture on the system clipboard (a screenshot, a picture copied in a
/// browser) places it on the current page, as Add Image does.
#[test]
fn a_picture_on_the_clipboard_is_pasted_onto_the_page() {
    // Three frames between modifier releases represent a short real key gesture.
    let mut h = harness_with_step_dt(1.0 / 60.0);
    let v = |pressed, modifiers| egui::Event::Key { key: egui::Key::V, physical_key: None, pressed, repeat: false, modifiers };
    let images = |h: &Harness<'static, PdfCraftApp>| added(h).iter().filter(|a| matches!(a.content, pdfcraft_engine::AddedContent::Image(_))).count();
    // Text on the clipboard: egui gets a Paste event instead of the press; nothing lands on the page.
    h.event(egui::Event::Paste("hello".into()));
    h.event(v(false, egui::Modifiers::COMMAND));
    h.run_steps(3);
    assert_eq!(images(&h), 0);
    // A plain V comes through pressed and released: it picks the Select tool, it doesn't paste.
    h.event(v(true, egui::Modifiers::NONE));
    h.run_steps(1);
    h.event(v(false, egui::Modifiers::NONE));
    h.run_steps(3);
    assert_eq!(images(&h), 0, "a plain V doesn't paste");
    // The integration delivers image pixels and consumes the native shortcut keys.
    h.event(egui::Event::PasteImage(std::sync::Arc::new(egui::ColorImage::filled([30, 20], egui::Color32::GRAY))));
    h.run_steps(3);
    let a = added(&h);
    assert_eq!(a.len(), 1);
    let pdfcraft_engine::AddedContent::Image(img) = &a[0].content else { panic!("an image was added") };
    assert_eq!(img.rect, [135.0, 190.0, 165.0, 210.0], "in the middle of the page, at its own size");
    assert_eq!(h.state().views[0].session.content.selected, Some((0, 0)));
    {
        let s = h.state();
        assert_eq!(s.session.get(s.views[0].id).unwrap().can_undo(), Some("Add image"));
    }
    // Modifier release order does not change delivery of the next image paste.
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::COMMAND));
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.event(egui::Event::PasteImage(std::sync::Arc::new(egui::ColorImage::filled([30, 20], egui::Color32::GRAY))));
    h.event(v(false, egui::Modifiers::NONE));
    h.run_steps(3);
    assert_eq!(images(&h), 2, "Ctrl released first");
    // A text field with the keyboard keeps ⌘V for itself.
    assert!(h.execute("edit.find"));
    h.run_steps(3);
    h.event(egui::Event::PasteImage(std::sync::Arc::new(egui::ColorImage::filled([30, 20], egui::Color32::GRAY))));
    h.run_steps(3);
    assert_eq!(images(&h), 2, "the Find field has the keyboard");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    // Organize Pages keeps ⌘V for pages.
    assert!(h.execute("page.organize"));
    h.run_steps(4);
    assert!(h.state().views[0].organize);
    h.event(egui::Event::PasteImage(std::sync::Arc::new(egui::ColorImage::filled([30, 20], egui::Color32::GRAY))));
    h.run_steps(3);
    assert_eq!(images(&h), 2, "Organize Pages pastes pages");
    h.state_mut().views[0].organize = false;
    h.run_steps(3);
    // Prepare Form keeps ⌘V for form fields.
    assert!(h.execute("form.prepare"));
    h.run_steps(3);
    assert!(h.state().is_preparing());
    h.event(egui::Event::PasteImage(std::sync::Arc::new(egui::ColorImage::filled([30, 20], egui::Color32::GRAY))));
    h.run_steps(3);
    assert_eq!(images(&h), 2, "Prepare Form pastes fields");
}

/// #9016: the default Add Text style accepts Greek and commits the typed text.
#[test]
fn add_text_accepts_greek_with_the_default_font() {
    let _gpu = gpu();
    let mut h = harness();
    assert!(h.execute("edit.text"));
    h.run_steps(2);
    let point = at(&h, 40.0, 300.0);
    click(&mut h, point);
    let word = "Δοκιμή ελληνικού κειμένου";
    h.event(egui::Event::Text(word.into()));
    h.run_steps(3);
    let draft = h.state().views[0].session.content.draft.as_ref().expect("Greek draft is open");
    assert_eq!(draft.text, word);
    assert!(draft.style.font_resource.is_none(), "the default style has no selected document font");
    h.get_by_label("Done adding text").click();
    h.run_steps(3);
    assert_eq!(texts(&h), [word]);
}

/// Release dfda6973e: a font refusal after Done or a click away must not consume the typing.
#[test]
fn a_refused_selected_font_draft_stays_editable_and_can_be_retried() {
    let _gpu = gpu();
    refused_selected_font_draft("Δοκιμή ελληνικού κειμένου", "U+0394");
}

/// #10737 leaves shaped text to the drawing-time check; this refusal still needs restoration.
#[test]
fn a_refused_shaped_selected_font_draft_stays_editable_and_can_be_retried() {
    let _gpu = gpu();
    refused_selected_font_draft("Cafe\u{0301}", "no embedded font program");
}

fn refused_selected_font_draft(word: &str, reason: &str) {
    for done in [false, true] {
        let pdf = pdfcraft_testkit::Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >>")
            .obj("<< /Type /Page /Parent 2 0 R /Resources << /Font << /R8 << /Type /Font /Subtype /Type1 /BaseFont /Times-Roman /Encoding /WinAnsiEncoding >> >> >> >>")
            .build();
        let mut h = harness_bytes(pdf);
        assert!(h.execute("edit.text"));
        h.run_steps(2);
        let point = at(&h, 40.0, 300.0);
        click(&mut h, point);
        h.state_mut().views[0].session.content.draft.as_mut().unwrap().style.font_resource = Some("R8".into());
        h.event(egui::Event::Text(word.into()));
        h.run_steps(3);
        let before = h.state().views[0].session.content.draft.clone().unwrap();
        if done {
            h.get_by_label("Done adding text").click();
            h.run_steps(3);
        } else {
            let elsewhere = at(&h, 40.0, 150.0);
            click(&mut h, elsewhere);
        }
        let draft = h.state().views[0].session.content.draft.as_ref().expect("refused typing stays open");
        assert_eq!(draft.text, before.text);
        assert_eq!(draft.rect, before.rect);
        assert_eq!(draft.style, before.style);
        assert!(texts(&h).is_empty(), "the refused edit adds nothing");
        assert_eq!(h.state().views[0].session.content.select_added, None);
        assert_eq!(h.state().quick_tool, QuickTool::AddText, "a refused Done does not leave the text tool");
        assert!(h.query_by_label_contains(reason).is_some(), "the refusal explains why the font cannot draw it");

        let ctx = h.ctx.clone();
        h.state_mut().use_files(
            &ctx,
            pdfcraft_ui_egui::FilePurpose::TextFont { page: 0 },
            vec![("Inter.ttf".into(), pdfcraft_fonts::INTER_REGULAR.to_vec())],
        );
        h.run_steps(3);
        h.get_by_label("Done adding text").click();
        h.run_steps(3);
        assert!(h.state().views[0].session.content.draft.is_none());
        assert_eq!(texts(&h), [word]);
        assert_eq!(h.state().quick_tool, QuickTool::Select);
    }
}

/// #125: text the standard fonts can't draw stays in the editor with a warning instead of being
/// written to the page as `?` (or lost).
#[test]
fn text_the_standard_fonts_cant_draw_stays_in_the_editor() {
    if crate::support::skip_without_glyphs("text_the_standard_fonts_cant_draw_stays_in_the_editor", "en", "Hello 世界") {
        return;
    }
    let _gpu = gpu();
    let mut h = harness();
    assert!(h.execute("edit.text"));
    h.run_steps(2);
    let p = at(&h, 40.0, 300.0);
    click(&mut h, p);
    h.event(egui::Event::Text("Hello 世界".into()));
    h.run_steps(2);
    h.get_by_label_contains("can't draw “世” (U+4E16)");
    if let Ok(dir) = std::env::var("PDFCRAFT_SHOTS") {
        h.render().unwrap().save(format!("{dir}/undrawable-text.png")).unwrap();
    }
    h.get_by_label("Done adding text").click();
    h.run_steps(3);
    assert!(texts(&h).is_empty(), "nothing was written to the page");
    let draft = h.state().views[0].session.content.draft.as_ref().map(|d| d.text.clone());
    assert_eq!(draft.as_deref(), Some("Hello 世界"), "the typed text is kept");
    // A click elsewhere on the page doesn't finish it, or replace it with a new box.
    let elsewhere = at(&h, 40.0, 150.0);
    click(&mut h, elsewhere);
    let draft = h.state().views[0].session.content.draft.as_ref().map(|d| d.text.clone());
    assert_eq!(draft.as_deref(), Some("Hello 世界"), "clicking elsewhere keeps the typed text");
    assert!(texts(&h).is_empty());
    // Once the text can be drawn, Done adds it (Done took the focus, so edit the draft directly).
    if let Some(d) = h.state_mut().views[0].session.content.draft.as_mut() {
        d.text = "Hello world".into();
    }
    h.run_steps(2);
    h.get_by_label("Done adding text").click();
    h.run_steps(3);
    assert_eq!(texts(&h), ["Hello world"]);
}

/// Text kept because it can't be drawn goes with its page when the page is deleted, so nothing
/// is left blocking Save out of sight.
#[test]
fn a_kept_draft_goes_with_its_deleted_page() {
    if crate::support::skip_without_glyphs("a_kept_draft_goes_with_its_deleted_page", "en", "日本語") {
        return;
    }
    let mut h = harness();
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::InsertBlankPage { at: 1, width: 612.0, height: 792.0 }));
    h.run_steps(2);
    assert!(h.execute("edit.text"));
    h.state_mut().views[0].go_to_page(1);
    h.run_steps(4);
    let p = h.state().views[0].page_screen_rect(1).expect("page 2 on screen").min + egui::vec2(40.0, 40.0);
    click(&mut h, p);
    h.event(egui::Event::Text("日本語".into()));
    h.run_steps(2);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().map(|d| (d.page, d.text.as_str())), Some((1, "日本語")));
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::DeletePages { pages: vec![1] }));
    h.run_steps(2);
    assert!(h.state().views[0].session.content.draft.is_none());
}

#[test]
fn typing_thai_text_keeps_marks_and_commits_to_page() {
    if pdfcraft_fonts::document_thai_font().is_none() {
        return;
    }
    let fonts = pdfcraft_ui_egui::fonts::ui_fonts(pdfcraft_ui_egui::i18n::Lang::EN).stack().flat_definitions();
    let face = pdfcraft_fonts::document_thai_font().unwrap();
    assert!(fonts.families[&egui::FontFamily::Proportional].contains(&face.name()));
    let mut h = harness();
    assert!(h.execute("edit.text"));
    h.run_steps(2);
    let p = at(&h, 40.0, 100.0);
    click(&mut h, p);
    h.event(egui::Event::Text("น้ำ กิ่ ผู้ใช้ Hello".into()));
    h.run_steps(3);
    let p = at(&h, 40.0, 200.0);
    click(&mut h, p);
    assert_eq!(texts(&h), ["น้ำ กิ่ ผู้ใช้ Hello"]);
}

#[test]
fn finished_text_over_form_field_keeps_selection_and_drag_ownership() {
    let mut h = harness();
    assert!(h.execute("edit.text"));
    h.run_steps(2);
    let p = at(&h, 60.0, 202.0);
    click(&mut h, p);
    h.event(egui::Event::Text("Reviewed".into()));
    h.run_steps(2);
    h.get_by_label("Done adding text").click();
    h.run_steps(3);
    assert_eq!(texts(&h), ["Reviewed"]);
    let rect = added(&h)[0].content.rect();
    let mid_x = ((rect[0] + rect[2]) / 2.0) as f32;
    let mid_y = ((rect[1] + rect[3]) / 2.0) as f32;
    assert!((20.0..280.0).contains(&mid_x) && (180.0..200.0).contains(&mid_y), "fixture text must overlap city: {rect:?}");
    let center = at(&h, mid_x, 400.0 - mid_y);
    click(&mut h, center);
    assert!(h.state().views[0].session.forms.focus.is_none(), "selecting finished text must not focus the field underneath");
    assert_eq!(h.state().views[0].session.content.selected, Some((0, 0)));
    h.run_steps(60);
    let start = at(&h, mid_x, 400.0 - mid_y);
    let end = at(&h, mid_x, 400.0 - mid_y - 80.0);
    h.drag_at(start);
    h.run_steps(1);
    for step in 1..=40 {
        h.hover_at(start + (end - start) * (step as f32 / 40.0));
        h.run_steps(1);
    }
    h.drop_at(end);
    h.run_steps(4);
    let moved = added(&h)[0].content.rect();
    for (actual, expected) in moved.into_iter().zip([rect[0], rect[1] + 80.0, rect[2], rect[3] + 80.0]) {
        assert!((actual - expected).abs() < 1.0, "text should move upward: {rect:?} -> {moved:?}");
    }
    assert!(h.state().views[0].session.forms.focus.is_none());
    let bare = at(&h, 270.0, 210.0);
    click(&mut h, bare);
    assert_eq!(h.state().views[0].session.forms.focus.as_ref().map(|f| f.name.as_str()), Some("city"));
}

fn text_over_city() -> Harness<'static, PdfCraftApp> {
    let mut h = harness_with_step_dt(1.0 / 60.0);
    assert!(h.execute("edit.text"));
    h.run_steps(2);
    let p = at(&h, 60.0, 202.0);
    click(&mut h, p);
    h.event(egui::Event::Text("Reviewed".into()));
    h.run_steps(2);
    h.get_by_label("Done adding text").click();
    h.run_steps(3);
    h
}

#[test]
fn finished_text_over_field_keeps_move_and_resize_cursors() {
    let mut h = text_over_city();
    let rect = added(&h)[0].content.rect();
    let center = at(&h, ((rect[0] + rect[2]) / 2.0) as f32, (400.0 - (rect[1] + rect[3]) / 2.0) as f32);
    h.hover_at(center);
    h.run_steps(2);
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Move);
    // The upper-right handle overlaps the city field; it retains its resize gesture.
    let corner = at(&h, rect[2] as f32, (400.0 - rect[3]) as f32);
    h.hover_at(corner);
    h.run_steps(2);
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::ResizeNeSw);
    let end = corner + egui::vec2(30.0, -20.0);
    h.drag_at(corner);
    h.run_steps(1);
    for step in 1..=20 {
        h.hover_at(corner + (end - corner) * (step as f32 / 20.0));
        h.run_steps(1);
    }
    h.drop_at(end);
    h.run_steps(4);
    let resized = added(&h)[0].content.rect();
    assert!(resized[2] > rect[2] + 1.0 && resized[3] > rect[3] + 1.0, "resize must retain ownership: {rect:?} -> {resized:?}");
    assert!(h.state().views[0].session.forms.focus.is_none());
}

#[test]
fn finished_text_over_field_still_opens_its_editor() {
    let mut h = text_over_city();
    let rect = added(&h)[0].content.rect();
    let center = at(&h, ((rect[0] + rect[2]) / 2.0) as f32, (400.0 - (rect[1] + rect[3]) / 2.0) as f32);
    h.run_steps(60);
    h.hover_at(center);
    h.run_steps(1);
    for _ in 0..2 {
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: center, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        }
        h.run_steps(1);
    }
    h.run_steps(2);
    assert!(h.state().views[0].session.content.draft.as_ref().is_some_and(|d| d.index == Some(0)), "double click edits the added text");
    assert!(h.state().views[0].session.forms.focus.is_none());
}

#[test]
fn closing_edit_panel_leaves_form_filling_available() {
    let mut h = text_over_city();
    h.set_option("left", "closed").unwrap();
    h.run_steps(3);
    let p = at(&h, 100.0, 210.0);
    click(&mut h, p);
    assert_eq!(h.state().views[0].session.forms.focus.as_ref().map(|f| f.name.as_str()), Some("city"));
}

/// The screen rectangle of an added item's display-space box (y up, from the page's bottom).
fn item_on_screen(h: &Harness<'static, PdfCraftApp>, r: [f64; 4]) -> egui::Rect {
    let s = h.state();
    let ph = s.session.get(s.views[0].id).unwrap().info.pages[0].height;
    let page = s.views[0].page_screen_rect(0).expect("on screen");
    let k = page.width() / 300.0;
    let p = |x: f64, y: f64| page.min + egui::vec2(x as f32 * k, (ph - y as f32) * k);
    egui::Rect::from_two_pos(p(r[0], r[1]), p(r[2], r[3]))
}

/// Dark pixels in `r`: glyph ink (the selection outline is blue, the page white).
fn ink(pixels: &image::RgbaImage, r: egui::Rect) -> usize {
    let (x0, y0, x1, y1) = (r.left().max(0.0) as u32, r.top().max(0.0) as u32, r.right() as u32, r.bottom() as u32);
    (y0..y1.min(pixels.height()))
        .flat_map(|y| (x0..x1.min(pixels.width())).map(move |x| (x, y)))
        .filter(|(x, y)| pixels.get_pixel(*x, *y).0[..3].iter().all(|v| *v < 90))
        .count()
}

/// Only the left part of the glyphs: kittest paints its cursor down and right of the pointer.
fn probe(r: egui::Rect) -> egui::Rect {
    egui::Rect::from_min_size(r.min, egui::vec2(r.width() * 0.6, r.height()))
}

/// Ink in the probes of the text's first and dragged places.
fn ink_at(h: &mut Harness<'static, PdfCraftApp>, from: egui::Rect, to: egui::Rect) -> (usize, usize) {
    let pixels = h.render().unwrap();
    (ink(&pixels, probe(from)), ink(&pixels, probe(to)))
}

/// Types text, finishes it, and drags it up without releasing, until the drag preview shows.
/// Returns the text's box, its screen rectangles before and after, and the pointer.
fn drag_added_text(h: &mut Harness<'static, PdfCraftApp>, jobs: Option<&craft::host::ManualJobs>) -> ([f64; 4], egui::Rect, egui::Rect, Pos2) {
    assert!(h.execute("edit.text"));
    h.run_steps(2);
    let p = at(h, 40.0, 300.0);
    click(h, p);
    h.event(egui::Event::Text("MMMMMMMM".into()));
    h.run_steps(2);
    h.get_by_label("Done adding text").click();
    h.run_steps(3);
    if let Some(jobs) = jobs {
        crate::support::settle_held(h, jobs);
    }
    let rect = added(h)[0].content.rect();
    let from = item_on_screen(h, rect);
    let shown = if jobs.is_some() {
        ink(&h.render().unwrap(), probe(from))
    } else {
        let mut shown = 0;
        for _ in 0..100 {
            h.run_steps(2);
            shown = ink(&h.render().unwrap(), probe(from));
            if shown > 20 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        shown
    };
    assert!(shown > 20, "the added text is on the page ({shown} dark pixels)");
    let grab = pos2(from.right() - 12.0, from.center().y);
    let shift = egui::vec2(0.0, -150.0);
    h.hover_at(grab);
    h.run_steps(1);
    h.drag_at(grab);
    h.run_steps(1);
    h.hover_at(grab + shift);
    let to = from.translate(shift);
    if let Some(jobs) = jobs {
        crate::support::settle_held(h, jobs);
    }
    if jobs.is_none() {
        for _ in 0..100 {
            h.run_steps(2);
            let (old, new) = ink_at(h, from, to);
            if old == 0 && new > 20 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    (rect, from, to, grab + shift)
}

/// #1488: while a finished text box is dragged, its text follows the box instead of staying put
/// until the button is released.
#[test]
fn dragged_text_follows_the_pointer_before_release() {
    let _gpu = gpu();
    let mut h = harness();
    let (rect, from, to, end) = drag_added_text(&mut h, None);
    if let Ok(dir) = std::env::var("PDFCRAFT_SHOTS") {
        h.render().unwrap().save(format!("{dir}/added-text-drag.png")).unwrap();
    }
    let (old, new) = ink_at(&mut h, from, to);
    assert!(new > 20, "the text is drawn where the box was dragged ({new} dark pixels)");
    assert_eq!(old, 0, "and no longer where it was");
    assert_eq!(added(&h)[0].content.rect(), rect, "nothing is applied before release");
    h.drop_at(end);
    h.run_steps(3);
    assert_ne!(added(&h)[0].content.rect(), rect, "releasing moves it");
}

/// #4464: what a dragged text box covered in its first place stays there; only the text follows
/// the pointer. The page has a red square under the text's first place and nothing elsewhere.
#[test]
fn dragged_text_leaves_what_it_covered_behind() {
    let _gpu = gpu();
    let content = "1 0 0 rg 20 60 240 70 re f";
    let pdf = format!(
        "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >> endobj\n3 0 obj << /Type /Page /Parent 2 0 R /Contents 4 0 R >> endobj\n4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\ntrailer << /Root 1 0 R >>\n%%EOF",
        content.len()
    );
    let mut h = harness_bytes(pdf.into_bytes());
    let (rect, from, to, end) = drag_added_text(&mut h, None);
    assert!(rect[0] > 20.0 && rect[2] < 260.0 && rect[1] > 60.0 && rect[3] < 130.0, "the text starts on the red square: {rect:?}");
    if let Ok(dir) = std::env::var("PDFCRAFT_SHOTS") {
        h.render().unwrap().save(format!("{dir}/added-text-drag-over-red.png")).unwrap();
    }
    let pixels = h.render().unwrap();
    let red = |r: egui::Rect| {
        let (x0, y0, x1, y1) = (r.left().max(0.0) as u32, r.top().max(0.0) as u32, r.right() as u32, r.bottom() as u32);
        (y0..y1.min(pixels.height()))
            .flat_map(|y| (x0..x1.min(pixels.width())).map(move |x| (x, y)))
            .filter(|(x, y)| matches!(pixels.get_pixel(*x, *y).0, [r, g, b, _] if r > 200 && g < 80 && b < 80))
            .count()
    };
    let (old, new) = ink_at(&mut h, from, to);
    assert!(new > 20 && old == 0, "the text follows the pointer ({old} old, {new} new)");
    assert!(red(from) > 100, "the red square stays where the text was ({} red pixels)", red(from));
    assert_eq!(red(to), 0, "and doesn't come along with the text");
    h.drop_at(end);
    h.run_steps(3);
    assert_ne!(added(&h)[0].content.rect(), rect, "releasing moves it");
}

/// After release the text stays in its new place while the page is re-rendered with the move,
/// instead of jumping back to where it was for those frames.
#[test]
fn released_text_does_not_jump_back_before_the_page_is_redrawn() {
    let _gpu = gpu();
    let content = "";
    let pdf = format!(
        "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >> endobj\n3 0 obj << /Type /Page /Parent 2 0 R /Contents 4 0 R >> endobj\n4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\ntrailer << /Root 1 0 R >>\n%%EOF",
        content.len()
    );
    let (mut h, jobs) = held_harness_bytes(pdf.into_bytes());
    let (rect, from, to, end) = drag_added_text(&mut h, Some(&jobs));
    h.drop_at(end);
    // Keep the replacement raster queued while checking the released preview.
    h.step();
    assert!(h.state().render_pending(), "the replacement page is waiting to render");
    assert!(jobs.waiting() > 0, "the replacement render is held");
    for frame in 0..3 {
        let (old, new) = ink_at(&mut h, from, to);
        assert_eq!(old, 0, "frame {frame} after release: the text is back where it was");
        assert!(new > 20, "frame {frame} after release: the text is missing at its new place ({new} dark pixels)");
        h.step();
    }
    assert_ne!(added(&h)[0].content.rect(), rect, "the move is applied");
    crate::support::settle_held(&mut h, &jobs);
    h.run_steps(2);
    let (old, new) = ink_at(&mut h, from, to);
    assert!(new > 20 && old == 0, "the redrawn page has the text in its new place ({old} old, {new} new)");
}

/// The first page as the view shows it, turned by View ▸ Rotate view.
fn page_map(h: &Harness<'static, PdfCraftApp>) -> pdfcraft_ui_egui::canvas::PageXform {
    let view = &h.state().views[0];
    let page = &h.state().session.get(view.id).unwrap().info.pages[0];
    pdfcraft_ui_egui::canvas::PageXform { rect: view.page_screen_rect(0).unwrap(), rot: view.view.rotation, pw: page.width, ph: page.height }
}

/// The screen rectangle of a display-space box (y up) in a turned view.
fn turned_on_screen(h: &Harness<'static, PdfCraftApp>, r: [f64; 4]) -> egui::Rect {
    let map = page_map(h);
    let [x0, y0, x1, y1] = r.map(|v| v as f32);
    map.view_rect([x0, map.ph - y1, x1, map.ph - y0])
}

/// Where the square of [`marked_page`] is.
const MARK: [f64; 4] = [260.0, 10.0, 290.0, 40.0];

/// A 300 x 400 page with this `/Rotate`, empty but for a black square ([`MARK`]) in a corner.
fn marked_page(page_rotate: u16) -> Vec<u8> {
    let [x0, y0, x1, y1] = MARK;
    let content = format!("0 g {x0} {y0} {} {} re f", x1 - x0, y1 - y0);
    format!(
        "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >> endobj\n3 0 obj << /Type /Page /Parent 2 0 R /Rotate {page_rotate} /Contents 4 0 R >> endobj\n4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\ntrailer << /Root 1 0 R >>\n%%EOF",
        content.len()
    )
    .into_bytes()
}

/// Adds `text` with the Text tool by a click at `p`, and finishes it.
fn add_text_at(h: &mut Harness<'static, PdfCraftApp>, p: Pos2, text: &str) {
    assert!(h.execute("edit.text"));
    h.run_steps(2);
    click(h, p);
    h.event(egui::Event::Text(text.into()));
    h.run_steps(2);
    h.get_by_label("Done adding text").click();
    h.run_steps(3);
}

/// Presses at `from`, moves by `shift` and lets go.
fn drag_by(h: &mut Harness<'static, PdfCraftApp>, from: Pos2, shift: egui::Vec2) {
    h.hover_at(from);
    h.run_steps(2);
    h.drag_at(from);
    h.run_steps(1);
    for step in 1..=10 {
        h.hover_at(from + shift * (step as f32 / 10.0));
        h.run_steps(1);
    }
    h.drop_at(from + shift);
    h.run_steps(4);
}

/// Text lands where the page is clicked, and follows the pointer when it is moved or resized,
/// whichever way View ▸ Rotate view turns the page, on top of the page's own `/Rotate`.
#[test]
fn added_text_goes_where_the_pointer_is_in_a_turned_view() {
    let mut wrong = Vec::new();
    for page_rotate in [0, 90] {
        for view in ["0", "90", "180", "270"] {
            let case = format!("page {page_rotate}, view {view}");
            let mut h = harness_bytes(marked_page(page_rotate));
            h.set_option("rotate", view).unwrap();
            h.run_steps(3);
            let map = page_map(&h);
            let p = map.norm_to_screen(50.0 / map.pw, 150.0 / map.ph);
            add_text_at(&mut h, p, "Turned");
            let placed = added(&h)[0].content.rect();
            // The text starts at its box's top left, on the page.
            let start = map.norm_to_screen(placed[0] as f32 / map.pw, 1.0 - placed[3] as f32 / map.ph);
            if start.distance(p) > 2.0 {
                wrong.push(format!("{case}: clicked at {p:?}, the text starts at {start:?}"));
            }
            // Dragged by its middle, the box moves as far as the pointer does.
            let (before, shift) = (turned_on_screen(&h, placed), egui::vec2(24.0, 18.0));
            drag_by(&mut h, before.center(), shift);
            let moved = added(&h)[0].content.rect();
            let after = turned_on_screen(&h, moved);
            if after.center().distance(before.center() + shift) > 2.0 {
                wrong.push(format!("{case}: moved by {:?}, not {shift:?}", after.center() - before.center()));
            }
            // Dragged by the corner at the bottom right of the screen, the box's sides follow. Its
            // height follows its lines, from the top.
            let grow = egui::vec2(24.0, 18.0);
            drag_by(&mut h, after.right_bottom(), grow);
            let resized = added(&h)[0].content.rect();
            let (a, b) = (map.screen_to_view(after.min), map.screen_to_view(after.max + grow));
            let expected = [a.0.min(b.0), a.0.max(b.0), map.ph - a.1.min(b.1)];
            let got = [resized[0], resized[2], resized[3]].map(|v| v as f32);
            if got.iter().zip(expected).any(|(g, e)| (g - e).abs() > 2.0) {
                wrong.push(format!("{case}: resized to left, right, top {got:?}, not {expected:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The box is typed in upright over a turned page, so the page's edge does not keep it on screen.
#[test]
fn the_text_box_stays_in_sight_at_the_side_of_a_turned_page() {
    let mut h = harness_bytes(marked_page(0));
    h.set_option("rotate", "90").unwrap();
    h.run_steps(3);
    assert!(h.execute("edit.text"));
    h.run_steps(2);
    // The page's top is on the right of the screen.
    let map = page_map(&h);
    click(&mut h, map.norm_to_screen(50.0 / map.pw, 5.0 / map.ph));
    let viewport = h.state().views[0].viewport_rect();
    let editor = h.query_all_by_label("Added text").map(|n| n.rect()).max_by(|a, b| a.width().total_cmp(&b.width())).expect("the open box");
    assert!(editor.right() <= viewport.right() + 1.0, "the box ends at {}, the document area at {}", editor.right(), viewport.right());
    // As wide as the text's box is on the page, whose width lies down the screen.
    let draft = h.state().views[0].session.content.draft.as_ref().expect("an open box").rect;
    let width = (draft[2] - draft[0]) as f32 * map.rect.height() / map.pw;
    assert!((editor.width() - width).abs() < 2.0, "the box is {} wide, its text wraps at {width}", editor.width());
}

/// The open box, by its editor.
fn open_box(h: &Harness<'static, PdfCraftApp>) -> egui::Rect {
    h.query_all_by_label("Added text").map(|n| n.rect()).max_by(|a, b| a.width().total_cmp(&b.width())).expect("the open box")
}

/// With rulers shown, a box whose text starts left of the document area stops at the ruler, not under it.
#[test]
fn the_text_box_stays_beside_the_ruler_in_a_turned_view() {
    let mut h = harness_bytes(marked_page(0));
    assert!(h.execute("view.rulers"));
    h.set_option("rotate", "90").unwrap();
    h.set_option("zoom", "300").unwrap();
    h.run_steps(3);
    assert!(h.execute("edit.text"));
    h.run_steps(2);
    let viewport = h.state().views[0].viewport_rect();
    click(&mut h, pos2(viewport.left() + 100.0, viewport.center().y));
    h.event(egui::Event::Text("Hi".into()));
    h.run_steps(2);
    // Over the page, not over the box.
    h.hover_at(pos2(viewport.center().x, viewport.bottom() - 60.0));
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(-300.0, 0.0),
        modifiers: egui::Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Trackpad,
    });
    h.run_steps(6);
    let viewport = h.state().views[0].viewport_rect();
    let draft = h.state().views[0].session.content.draft.as_ref().expect("an open box").rect;
    let map = page_map(&h);
    let start = map.norm_to_screen(draft[0] as f32 / map.pw, 1.0 - draft[3] as f32 / map.ph);
    assert!(start.x < viewport.left() - 50.0, "the text starts at {start:?}, in sight in {viewport:?}");
    let editor = open_box(&h);
    assert!(editor.width() < viewport.width(), "the box fits in the document area");
    assert!((editor.left() - viewport.left()).abs() < 1.0, "the box starts at {}, the document area at {}", editor.left(), viewport.left());
    // What lies under the ruler is cut off the editor's rectangle, so its whole width shows that nothing does.
    let width = (draft[2] - draft[0]) as f32 * map.rect.height() / map.pw;
    assert!((editor.width() - width).abs() < 2.0, "{} of the box's {width} are in sight", editor.width());
}

/// The upright box over a turned page lies across what is beside its text: its paper hides that,
/// also once the page is drawn without the text.
#[test]
fn the_box_over_existing_text_hides_the_page_under_it_in_a_turned_view() {
    let _gpu = gpu();
    let content = "1 0 0 rg 0 0 300 400 re f";
    let pdf = format!(
        "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >> endobj\n3 0 obj << /Type /Page /Parent 2 0 R /Contents 4 0 R >> endobj\n4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\ntrailer << /Root 1 0 R >>\n%%EOF",
        content.len()
    );
    for view in ["90", "180", "270"] {
        let (mut h, jobs) = held_harness_bytes(pdf.clone().into_bytes());
        h.set_option("rotate", view).unwrap();
        h.run_steps(3);
        let map = page_map(&h);
        add_text_at(&mut h, map.norm_to_screen(100.0 / map.pw, 200.0 / map.ph), "MMMM");
        crate::support::settle_held(&mut h, &jobs);
        let on_text = turned_on_screen(&h, added(&h)[0].content.rect()).center();
        assert!(h.execute("edit.edit_text"));
        h.run_steps(3);
        click(&mut h, on_text);
        h.event(egui::Event::Text("M".into()));
        crate::support::settle_held(&mut h, &jobs);
        h.run_steps(2);
        let draft = h.state().views[0].session.content.draft.as_ref().expect("an open box");
        assert!(draft.index.is_some(), "view {view}: the box is over the text that is there");
        let pixels = h.render().unwrap();
        let red = |r: egui::Rect| {
            (r.top() as u32..r.bottom() as u32)
                .flat_map(|y| (r.left() as u32..r.right() as u32).map(move |x| (x, y)))
                .filter(|(x, y)| matches!(pixels.get_pixel(*x, *y).0, [r, g, b, _] if r > 200 && g < 80 && b < 80))
                .count()
        };
        assert!(red(map.rect.intersect(h.state().views[0].viewport_rect())) > 1000, "view {view}: the page is red");
        assert_eq!(red(open_box(&h).shrink(2.0)), 0, "view {view}: the page shows through the box");
    }
}

/// A box wider than the document area can't be in sight whole: its caret is, at either end of the line, whether
/// the text keeps the box's left edge or its right one.
#[test]
fn the_caret_of_a_wide_text_box_stays_in_sight_in_a_turned_view() {
    /// Where the start and the end of `text` are drawn, across the screen.
    fn drawn(h: &Harness<'static, PdfCraftApp>, text: &str) -> Option<(f32, f32)> {
        fn walk(shape: &egui::Shape, text: &str) -> Option<(f32, f32)> {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text)),
                egui::Shape::Text(t) if t.galley.text() == text => {
                    let row = t.galley.rows.first()?;
                    let start = t.pos.x + row.pos.x;
                    Some((start, start + row.row.size.x))
                }
                _ => None,
            }
        }
        h.output().shapes.iter().find_map(|clipped| walk(&clipped.shape, text))
    }
    for align in [pdfcraft_engine::TextAlign::Right, pdfcraft_engine::TextAlign::Left] {
        let mut h = harness_bytes(marked_page(0));
        h.set_option("rotate", "90").unwrap();
        h.set_option("zoom", "800").unwrap();
        h.run_steps(3);
        let viewport = h.state().views[0].viewport_rect();
        h.hover_at(viewport.center());
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, 10_000.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Trackpad,
        });
        h.run_steps(6);
        assert!(h.execute("edit.text"));
        h.state_mut().text_style.align = align;
        h.run_steps(2);
        // The page's left edge is at the top of the screen, so the box has nearly the page's width.
        let viewport = h.state().views[0].viewport_rect();
        let p = pos2(viewport.center().x, viewport.top() + 100.0);
        assert!(page_map(&h).rect.contains(p), "the click is on the page");
        click(&mut h, p);
        let text = "MMMMMMMMMMMMMM";
        h.event(egui::Event::Text(text.into()));
        h.run_steps(3);
        let (start, end) = drawn(&h, text).expect("the typed text");
        assert!(end - start > viewport.width(), "{align:?}: the line is wider than the document area: {start} to {end}");
        assert!(end > viewport.left() && end <= viewport.right(), "{align:?}: the caret is at the end, {end}, outside {viewport:?}");
        h.key_press(egui::Key::Home);
        h.run_steps(3);
        let (start, _) = drawn(&h, text).expect("the typed text");
        assert!(start >= viewport.left() && start < viewport.right(), "{align:?}: the caret is at the start, {start}, outside {viewport:?}");
    }
}

/// The preview of a dragged text box shows the turned page and the text on it, before the release
/// and until the page is drawn again.
#[test]
fn dragged_text_follows_the_pointer_in_a_turned_view() {
    let _gpu = gpu();
    for view in ["90", "180", "270"] {
        let (mut h, jobs) = held_harness_bytes(marked_page(0));
        h.set_option("rotate", view).unwrap();
        h.run_steps(3);
        let map = page_map(&h);
        add_text_at(&mut h, map.norm_to_screen(50.0 / map.pw, 150.0 / map.ph), "MMMMMMMM");
        crate::support::settle_held(&mut h, &jobs);
        let rect = added(&h)[0].content.rect();
        // The start of the text: the pointer, whose picture is dark too, is at the box's middle.
        let from = turned_on_screen(&h, [rect[0], rect[1], rect[0] + 60.0, rect[3]]);
        assert!(ink(&h.render().unwrap(), from) > 20, "view {view}: the text is on the page");
        let shift = if from.width() < from.height() { egui::vec2(-90.0, 0.0) } else { egui::vec2(0.0, -90.0) };
        let (to, grab) = (from.translate(shift), turned_on_screen(&h, rect).center());
        h.hover_at(grab);
        h.run_steps(1);
        h.drag_at(grab);
        h.run_steps(1);
        h.hover_at(grab + shift);
        crate::support::settle_held(&mut h, &jobs);
        let mark = turned_on_screen(&h, MARK);
        let look = |h: &mut Harness<'static, PdfCraftApp>, when: &str| {
            let pixels = h.render().unwrap();
            let (old, new) = (ink(&pixels, from), ink(&pixels, to));
            assert!(old == 0 && new > 20, "view {view}, {when}: {old} dark pixels where the text was, {new} where it goes");
            assert!(ink(&pixels, mark) > 1000, "view {view}, {when}: the page under the text is not turned as the view is");
        };
        look(&mut h, "dragged");
        h.drop_at(grab + shift);
        h.step();
        look(&mut h, "released");
        crate::support::settle_held(&mut h, &jobs);
        h.run_steps(2);
        look(&mut h, "drawn again");
    }
}

/// Format text sets the armed Add text style through its labelled controls: an alignment chosen
/// from the flyout and a style button each land in `text_style`.
#[test]
fn format_text_panel_sets_alignment_and_bold_for_the_armed_style() {
    let mut h = harness();
    assert!(h.execute("edit.text"));
    h.run_steps(3);
    h.get_by_label("Alignment").click();
    h.run_steps(2);
    h.get_by_label("Center text").click();
    h.run_steps(2);
    assert_eq!(h.state().text_style.align, pdfcraft_engine::TextAlign::Center);
    h.get_by_label("Bold").click();
    h.run_steps(2);
    assert!(h.state().text_style.bold);
}

/// Opening right-aligned added text to edit it shows it right-aligned, as the page does, not at
/// the box's left edge, where it never was.
#[test]
fn the_text_editor_keeps_the_boxs_alignment() {
    let _gpu = gpu();
    let mut h = harness();
    let rect = [40.0, 195.0, 240.0, 210.0];
    let text = pdfcraft_engine::AddedText { rect, text: "Hi".into(), align: pdfcraft_engine::TextAlign::Right, ..Default::default() };
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::AddText { page: 0, text }));
    assert!(h.execute("edit.text"));
    h.run_steps(3);
    let point = at(&h, 200.0, 195.0);
    click(&mut h, point);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().and_then(|d| d.index), Some(0), "the editor opened on the text");
    h.run_steps(3);
    let r = item_on_screen(&h, rect);
    let pixels = h.render().unwrap();
    let left = ink(&pixels, egui::Rect::from_min_max(r.min, pos2(r.center().x, r.max.y)));
    let right = ink(&pixels, egui::Rect::from_min_max(pos2(r.center().x, r.min.y), r.max));
    assert!(left == 0 && right > 20, "the text is drawn at the right ({left} dark pixels left, {right} right)");
}

/// A box narrower than the editor's least width (60 points on screen): right-aligned text stays
/// at the box's right edge, not the wider editor's, which lies past it.
#[test]
fn the_text_editor_aligns_a_narrow_box_to_its_own_edge() {
    let _gpu = gpu();
    let mut h = harness();
    let rect = [40.0, 195.0, 60.0, 210.0];
    let text = pdfcraft_engine::AddedText { rect, text: "Hi".into(), align: pdfcraft_engine::TextAlign::Right, ..Default::default() };
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::AddText { page: 0, text }));
    assert!(h.execute("edit.text"));
    h.run_steps(3);
    let point = at(&h, 50.0, 195.0);
    click(&mut h, point);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().and_then(|d| d.index), Some(0), "the editor opened on the text");
    h.run_steps(3);
    let r = item_on_screen(&h, rect);
    assert!(r.width() < 60.0, "the box is narrower than the editor: {}", r.width());
    let pixels = h.render().unwrap();
    let inside = ink(&pixels, r);
    let edge = ink(&pixels, egui::Rect::from_min_max(pos2(r.right() - r.width() * 0.25, r.min.y), r.max));
    let past = ink(&pixels, egui::Rect::from_min_max(pos2(r.right() + 2.0, r.min.y), pos2(r.right() + 40.0, r.max.y)));
    assert!(
        inside > 20 && edge > 0 && past == 0,
        "the text is drawn in its box, up to its right edge ({inside} dark pixels in it, {edge} in its last quarter, {past} past it)"
    );
}

/// Added text takes character spacing from Format text (#4245), typed into its field in points.
#[test]
fn format_text_sets_character_spacing_for_added_text() {
    let mut h = harness();
    assert!(h.execute("edit.text"));
    h.run_steps(3);
    h.get_by_label("Character spacing").click();
    h.run_steps(2);
    h.event(egui::Event::Text(crate::support::typed_decimal(2.5, 1)));
    h.run_steps(1);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert_eq!(h.state().text_style.char_spacing, 2.5);
}

/// The same when the line is right-aligned on its own while the box keeps Left: all its lines
/// share one alignment, so the editor keeps the box's right edge for them.
#[test]
fn the_text_editor_aligns_a_narrow_box_whose_lines_share_an_alignment() {
    let _gpu = gpu();
    let mut h = harness();
    let rect = [40.0, 195.0, 60.0, 210.0];
    let text = pdfcraft_engine::AddedText { rect, text: "Hi".into(), aligns: vec![Some(pdfcraft_engine::TextAlign::Right)], ..Default::default() };
    assert_eq!(text.align, pdfcraft_engine::TextAlign::Left);
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::AddText { page: 0, text }));
    assert!(h.execute("edit.text"));
    h.run_steps(3);
    let point = at(&h, 50.0, 195.0);
    click(&mut h, point);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().and_then(|d| d.index), Some(0), "the editor opened on the text");
    h.run_steps(3);
    let r = item_on_screen(&h, rect);
    let pixels = h.render().unwrap();
    let inside = ink(&pixels, r);
    let edge = ink(&pixels, egui::Rect::from_min_max(pos2(r.right() - r.width() * 0.25, r.min.y), r.max));
    let past = ink(&pixels, egui::Rect::from_min_max(pos2(r.right() + 2.0, r.min.y), pos2(r.right() + 40.0, r.max.y)));
    assert!(
        inside > 20 && edge > 0 && past == 0,
        "the text is drawn in its box, up to its right edge ({inside} dark pixels in it, {edge} in its last quarter, {past} past it)"
    );
}

/// Where a mode bar tab is, by its label.
fn mode_tab(h: &Harness<'static, PdfCraftApp>, label: &str) -> egui::Rect {
    h.get_all_by_role_and_label(egui::accesskit::Role::Tab, label).map(|n| n.rect()).find(|r| r.bottom() < 120.0).expect("a mode tab")
}

/// Scroll `what` across the mode bar, then hover each tab it lies under.
fn hover_mode_tabs(h: &mut Harness<'static, PdfCraftApp>, what: impl Fn(&Harness<'static, PdfCraftApp>) -> egui::Rect) {
    let page = |h: &Harness<'static, PdfCraftApp>| h.state().views[0].page_screen_rect(0).expect("on screen");
    let y = what(h).center().y - page(h).top();
    let tabs = mode_tab(h, "Convert").center().y;
    h.state_mut().views[0].view.go_to = Some(GoTo::Top { page: 0, fraction: 0.0 });
    h.run_steps(4);
    let top = page(h).top();
    h.state_mut().views[0].view.go_to = Some(GoTo::Top { page: 0, fraction: ((top - (tabs - y)) / page(h).height()).into() });
    h.run_steps(4);
    let under = what(h);
    for label in ["All tools", "Edit", "Convert", "E-Sign"] {
        let at = mode_tab(h, label).center();
        assert!(under.contains(at), "{under:?} lies under {label} at {at:?}");
        h.hover_at(at);
        h.run_steps(2);
    }
}

/// Add text scrolled under the mode bar must not take the tabs' clicks (#2755).
#[test]
fn mode_tabs_keep_clicks_over_added_text_scrolled_under_them() {
    let mut h = harness();
    assert!(h.execute("edit.text"));
    h.set_option("left", "closed").unwrap();
    // The page across the window, so text placed at its left edge reaches under the tabs.
    h.state_mut().views[0].view.fit = pdfcraft_ui_egui::canvas::Fit::Width;
    h.run_steps(4);
    assert_eq!(h.state().quick_tool, QuickTool::AddText);
    // The empty page, ready for text.
    hover_mode_tabs(&mut h, |h| item_on_screen(h, [10.0, 290.0, 210.0, 305.0]));
    // Text kept by a click lower down, which starts a second box (#74).
    h.state_mut().views[0].view.go_to = Some(GoTo::Top { page: 0, fraction: 0.0 });
    h.run_steps(4);
    let p = at(&h, 10.0, 40.0);
    click(&mut h, p);
    h.event(egui::Event::Text("Reviewed".into()));
    h.run_steps(2);
    let p = at(&h, 10.0, 120.0);
    click(&mut h, p);
    h.event(egui::Event::Text("Approved".into()));
    h.run_steps(2);
    assert_eq!(texts(&h), ["Reviewed"]);
    let kept = added(&h)[0].content.rect();
    hover_mode_tabs(&mut h, |h| item_on_screen(h, kept));
    // The second box, still being typed.
    let draft = |h: &Harness<'static, PdfCraftApp>| item_on_screen(h, h.state().views[0].session.content.draft.as_ref().expect("the open box").rect);
    hover_mode_tabs(&mut h, draft);
    let convert = mode_tab(&h, "Convert").center();
    click(&mut h, convert);
    assert_eq!(h.state().mode, pdfcraft_ui_egui::Mode::Convert, "the tab takes the click, not the box");
}

/// Red pixels in `r`: the test picture.
fn red(pixels: &image::RgbaImage, r: egui::Rect) -> usize {
    let (x0, y0, x1, y1) = (r.left().max(0.0) as u32, r.top().max(0.0) as u32, r.right() as u32, r.bottom() as u32);
    (y0..y1.min(pixels.height()))
        .flat_map(|y| (x0..x1.min(pixels.width())).map(move |x| (x, y)))
        .filter(|(x, y)| matches!(pixels.get_pixel(*x, *y).0, [r, g, b, _] if r > 150 && g < 90 && b < 90))
        .count()
}

/// An added picture resized by a corner is drawn at its new size while dragged and after the
/// release until the page is rendered again. It used to stay at its old size under the outline for
/// the whole drag, and to show there again after the release.
#[test]
fn a_resized_added_picture_shows_only_at_its_new_size() {
    let _gpu = gpu();
    let (mut h, jobs) = held_harness();
    assert!(h.execute("edit.edit_text"));
    h.run_steps(2);
    let img = craft_image_codecs::Image::from_u8(60, 60, craft_image_codecs::ChannelLayout::Rgb, [200u8, 30, 30].repeat(3600)).unwrap();
    let png = craft_image_codecs::encode(&img, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default()).unwrap();
    let ctx_h = h.ctx.clone();
    h.state_mut().add_image(&ctx_h, "red.png".into(), png);
    jobs.run_all();
    h.run_steps(3);
    assert_eq!(h.state().views[0].session.content.selected, Some((0, 0)), "the picture is selected");
    crate::support::settle_held(&mut h, &jobs);
    let rect = added(&h)[0].content.rect();
    let r = item_on_screen(&h, rect);
    // The lower right corner to the middle: half the size, the upper left corner kept.
    let (grip, to) = (r.expand(1.0).right_bottom(), r.center());
    let kept = egui::Rect::from_min_max(r.min, r.center()).shrink(3.0);
    let gone = egui::Rect::from_min_max(r.center() + egui::vec2(4.0, 4.0), r.max - egui::vec2(3.0, 3.0));
    h.hover_at(grip);
    h.run_steps(1);
    h.drag_at(grip);
    h.run_steps(1);
    for k in 1..=4 {
        h.hover_at(grip + (to - grip) * (k as f32 / 4.0));
        h.run_steps(1);
    }
    crate::support::settle_held(&mut h, &jobs);
    let pixels = h.render().unwrap();
    assert!(red(&pixels, kept) > 100, "while dragged, the picture is drawn at its new size");
    assert_eq!(red(&pixels, gone), 0, "while dragged, the picture shows at its old size");
    assert_eq!(added(&h)[0].content.rect(), rect, "nothing is applied before release");
    // From here the renders wait: the frames below see the page as it was before the release.
    h.drop_at(to);
    for frame in 0..4 {
        h.step();
        let pixels = h.render().unwrap();
        assert!(red(&pixels, kept) > 100, "frame {frame} after the release: the picture is not at its new size");
        assert_eq!(red(&pixels, gone), 0, "frame {frame} after the release: the picture shows at its old size");
    }
    assert_ne!(added(&h)[0].content.rect(), rect, "the resize is applied");
    crate::support::settle_held(&mut h, &jobs);
    h.run_steps(2);
    let pixels = h.render().unwrap();
    assert!(red(&pixels, kept) > 100 && red(&pixels, gone) == 0, "the page raster has the picture at its new size");
}

/// #4477, #3938: in Edit a PDF, an added image can be resized repeatedly by its corner handles
/// (including the outer part of the handle circle and when a corner reaches past the page edge)
/// without losing selection to the object marquee, and dragging an out-of-bounds image back onto
/// the page does not smear edge pixels across the out-of-bounds half.
#[test]
fn added_picture_resizes_repeatedly_and_drags_back_from_out_of_bounds_without_smear() {
    let _gpu = gpu();
    let mut h = harness();
    assert!(h.execute("edit.edit_text"));
    h.run_steps(2);
    let img = craft_image_codecs::Image::from_u8(60, 60, craft_image_codecs::ChannelLayout::Rgb, [200u8, 30, 30].repeat(3600)).unwrap();
    let png = craft_image_codecs::encode(&img, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default()).unwrap();
    let ctx_h = h.ctx.clone();
    h.state_mut().add_image(&ctx_h, "red.png".into(), png);
    h.run_steps(3);
    crate::support::settle(&mut h);

    // 1. Grab the outer part of the lower-right corner handle (where the resize cursor is shown,
    // outside r.expand(2.0)) and drag inward along one axis to shrink the image.
    let rect0 = added(&h)[0].content.rect();
    let r0 = item_on_screen(&h, rect0);
    let grip1 = r0.expand(1.0).right_bottom() + egui::vec2(2.0, 2.0);
    h.hover_at(grip1);
    h.run_steps(2);
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::ResizeNwSe);
    let to1 = grip1 + egui::vec2(-30.0, 0.0);
    h.drag_at(grip1);
    h.run_steps(1);
    for k in 1..=4 {
        h.hover_at(grip1 + (to1 - grip1) * (k as f32 / 4.0));
        h.run_steps(1);
    }
    h.drop_at(to1);
    h.run_steps(3);
    assert_eq!(h.state().views[0].session.content.selected, Some((0, 0)), "the added image stays selected after releasing a corner resize");
    let rect1 = added(&h)[0].content.rect();
    assert!(rect1[2] - rect1[0] < (rect0[2] - rect0[0]) - 10.0, "first corner resize shrinks the image: {rect0:?} -> {rect1:?}");

    // 2. Immediately resize again right after letting go, stretching past the right page edge,
    // then shrink back from the out-of-bounds corner handle.
    let r1 = item_on_screen(&h, rect1);
    let page_right = h.state().views[0].page_screen_rect(0).unwrap().right();
    let grip2 = r1.expand(1.0).right_bottom();
    let to2 = pos2(page_right + 12.0, grip2.y);
    h.hover_at(grip2);
    h.run_steps(1);
    h.drag_at(grip2);
    h.run_steps(1);
    for k in 1..=4 {
        h.hover_at(grip2 + (to2 - grip2) * (k as f32 / 4.0));
        h.run_steps(1);
    }
    h.drop_at(to2);
    h.run_steps(3);
    let rect2 = added(&h)[0].content.rect();
    assert!(rect2[2] > 300.0, "second resize reaches past the page edge: {rect2:?}");

    // Grab the corner handle that now sits outside the page rect and shrink it back inside.
    let r2 = item_on_screen(&h, rect2);
    let grip3 = r2.expand(1.0).right_bottom();
    assert!(!h.state().views[0].page_screen_rect(0).unwrap().contains(grip3), "corner handle lies outside the page rect");
    let to3 = pos2(page_right - 40.0, grip3.y);
    h.hover_at(grip3);
    h.run_steps(2);
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::ResizeNwSe);
    h.drag_at(grip3);
    h.run_steps(1);
    for k in 1..=4 {
        h.hover_at(grip3 + (to3 - grip3) * (k as f32 / 4.0));
        h.run_steps(1);
    }
    h.drop_at(to3);
    h.run_steps(3);
    let rect3 = added(&h)[0].content.rect();
    assert!(rect3[2] < 300.0, "out-of-bounds corner handle still resizes the image back inside: {rect2:?} -> {rect3:?}");

    // 3. Place the image half below the bottom edge of the page (y = -30..30), wait for the page
    // raster, then drag it up into the page: the out-of-bounds bottom half must not smear the
    // page edge's red texels across the lower half during the drag preview.
    let img = match &added(&h)[0].content {
        pdfcraft_engine::AddedContent::Image(i) => pdfcraft_engine::AddedImage { rect: [120.0, -30.0, 180.0, 30.0], ..i.clone() },
        _ => panic!(),
    };
    let ctx_h = h.ctx.clone();
    assert!(
        h.state_mut()
            .apply_edit(&ctx_h, pdfcraft_engine::Edit::UpdateContent { page: 0, index: 0, content: pdfcraft_engine::AddedContent::Image(img) })
    );
    crate::support::settle(&mut h);
    let from = item_on_screen(&h, [120.0, -30.0, 180.0, 30.0]);
    let grab = pos2(from.center().x, from.top() + 10.0);
    let shift = egui::vec2(0.0, -120.0);
    h.hover_at(grab);
    h.run_steps(1);
    h.drag_at(grab);
    h.run_steps(1);
    for k in 1..=4 {
        h.hover_at(grab + shift * (k as f32 / 4.0));
        h.run_steps(1);
    }
    crate::support::settle(&mut h);
    let moved = from.translate(shift);
    let upper_half = egui::Rect::from_min_max(moved.min + egui::vec2(4.0, 4.0), pos2(moved.max.x - 4.0, moved.center().y - 4.0));
    let lower_half = egui::Rect::from_min_max(pos2(moved.min.x + 4.0, moved.center().y + 4.0), moved.max - egui::vec2(4.0, 4.0));
    let pixels = h.render().unwrap();
    if let Ok(dir) = std::env::var("PDFCRAFT_SHOTS") {
        pixels.save(format!("{dir}/added-image-outside-page-drag.png")).unwrap();
    }
    assert!(red(&pixels, upper_half) > 100, "the in-bounds half of the picture follows the drag");
    assert_eq!(red(&pixels, lower_half), 0, "the out-of-bounds half must not smear edge texels across the lower half");
    h.drop_at(grab + shift);
    crate::support::settle(&mut h);
}

/// A short page leaves empty window under the scroll content. A handle dragged into that
/// margin has to start another resize after the pointer is released.
#[test]
fn a_handle_in_the_viewport_below_a_short_page_starts_another_resize() {
    let _gpu = gpu();
    let mut h = harness();
    h.set_option("zoom", "50").unwrap();
    assert!(h.execute("edit.edit_text"));
    h.run_steps(2);
    let img = craft_image_codecs::Image::from_u8(60, 60, craft_image_codecs::ChannelLayout::Rgb, [200u8, 30, 30].repeat(3600)).unwrap();
    let png = craft_image_codecs::encode(&img, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default()).unwrap();
    let ctx_h = h.ctx.clone();
    h.state_mut().add_image(&ctx_h, "red.png".into(), png);
    h.run_steps(3);
    let img = match &added(&h)[0].content {
        pdfcraft_engine::AddedContent::Image(i) => pdfcraft_engine::AddedImage { rect: [40.0, 0.0, 100.0, 40.0], ..i.clone() },
        _ => panic!("added an image"),
    };
    let ctx_h = h.ctx.clone();
    assert!(
        h.state_mut()
            .apply_edit(&ctx_h, pdfcraft_engine::Edit::UpdateContent { page: 0, index: 0, content: pdfcraft_engine::AddedContent::Image(img) })
    );
    h.run_steps(3);
    let page = h.state().views[0].page_screen_rect(0).unwrap();
    let grip = item_on_screen(&h, [40.0, 0.0, 100.0, 40.0]).expand(1.0).right_bottom();
    let below = pos2(grip.x, page.bottom() + 80.0);
    assert!(below.y < 880.0, "the margin point stays in the window: {below:?}");
    h.hover_at(grip);
    h.run_steps(1);
    h.drag_at(grip);
    h.run_steps(1);
    for k in 1..=4 {
        h.hover_at(grip + (below - grip) * (k as f32 / 4.0));
        h.run_steps(1);
    }
    h.drop_at(below);
    h.run_steps(3);
    let pulled = added(&h)[0].content.rect();
    assert!(pulled[1] < -5.0, "the first drag leaves the page: {pulled:?}");
    let grip2 = item_on_screen(&h, pulled).expand(1.0).right_bottom();
    assert!(grip2.y > page.bottom() + 40.0, "the handle is below the page margin: grip {grip2:?} page {page:?}");
    let to = pos2(grip2.x, grip2.y - 36.0);
    h.hover_at(grip2);
    h.run_steps(1);
    h.drag_at(grip2);
    h.run_steps(1);
    for k in 1..=4 {
        h.hover_at(grip2 + (to - grip2) * (k as f32 / 4.0));
        h.run_steps(1);
    }
    h.drop_at(to);
    h.run_steps(3);
    let again = added(&h)[0].content.rect();
    assert!(again[1] > pulled[1] + 5.0, "the second press never started a resize: {pulled:?} -> {again:?}");
}

/// Bug A for added text: with one line of the box selected, an alignment applies to that line
/// only, as does a second one, the box stays open, and Undo puts it back and closes the box.
#[test]
fn aligning_a_selected_line_of_added_text_aligns_only_that_line() {
    let mut h = harness();
    let rect = [40.0, 195.0, 240.0, 220.0];
    let text = pdfcraft_engine::AddedText { rect, text: "Line one\nLine two".into(), ..Default::default() };
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::AddText { page: 0, text }));
    assert!(h.execute("edit.text"));
    h.run_steps(3);
    let point = at(&h, 45.0, 195.0);
    click(&mut h, point);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().and_then(|d| d.index), Some(0), "the editor opened on the text");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::End);
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Home);
    h.run_steps(2);
    let button = h.get_by_label("Alignment").rect().center();
    click(&mut h, button);
    let item = h.get_by_label("Right align text").rect().center();
    click(&mut h, item);
    let aligns = |h: &Harness<'static, PdfCraftApp>| match &added(h)[0].content {
        pdfcraft_engine::AddedContent::Text(t) => (t.align, t.aligns.clone()),
        _ => panic!(),
    };
    assert_eq!(aligns(&h), (pdfcraft_engine::TextAlign::Left, vec![None, Some(pdfcraft_engine::TextAlign::Right)]));
    assert!(h.state().views[0].session.content.draft.is_some(), "the box stays open");
    // A second choice, the line still selected, is for that line again.
    let button = h.get_by_label("Alignment").rect().center();
    click(&mut h, button);
    let item = h.get_by_label("Center text").rect().center();
    click(&mut h, item);
    assert_eq!(aligns(&h), (pdfcraft_engine::TextAlign::Left, vec![None, Some(pdfcraft_engine::TextAlign::Center)]));
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(4);
    assert_eq!(aligns(&h), (pdfcraft_engine::TextAlign::Left, vec![None, Some(pdfcraft_engine::TextAlign::Right)]), "Undo puts it back");
    assert!(h.state().views[0].session.content.draft.is_none(), "and closes the box");
    assert!(h.execute("edit.undo"));
    assert_eq!(aligns(&h), (pdfcraft_engine::TextAlign::Left, vec![]));
}

/// Two lines of added text with the same words, each aligned its own way: deleting the first line
/// with its break leaves the second line's alignment, not the deleted one's (CodeRabbit on
/// 648dd428).
#[test]
fn deleting_the_first_of_two_same_lines_keeps_the_second_lines_alignment() {
    use pdfcraft_engine::TextAlign::{Center, Right};
    let mut h = harness();
    let rect = [40.0, 195.0, 240.0, 220.0];
    let text = pdfcraft_engine::AddedText { rect, text: "Same\nSame".into(), aligns: vec![Some(Center), Some(Right)], ..Default::default() };
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::AddText { page: 0, text }));
    assert!(h.execute("edit.text"));
    h.run_steps(3);
    let point = at(&h, 120.0, 195.0);
    click(&mut h, point);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().and_then(|d| d.index), Some(0), "the editor opened on the text");
    // Select the first line with its break, and delete it.
    h.key_press(egui::Key::ArrowUp);
    h.key_press(egui::Key::Home);
    // "Same" and its line break.
    for _ in 0..5 {
        h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::ArrowRight);
    }
    h.key_press(egui::Key::Backspace);
    h.run_steps(2);
    let d = h.state().views[0].session.content.draft.as_ref().expect("still typing");
    assert_eq!((d.text.as_str(), d.style.aligns.clone()), ("Same", vec![Some(Right)]), "the second line's alignment stays");
}

/// The same with the alignment controls reached by keyboard or a screen reader (focused, then
/// pressed, with no pointer): the box stays open when the focus leaves it for the Format text
/// panel, and both choices are for the selected line.
#[test]
fn aligning_a_selected_line_of_added_text_by_keyboard_keeps_the_box_open() {
    let mut h = harness();
    let rect = [40.0, 195.0, 240.0, 220.0];
    let text = pdfcraft_engine::AddedText {
        rect,
        text: "Line one
Line two"
            .into(),
        ..Default::default()
    };
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::AddText { page: 0, text }));
    assert!(h.execute("edit.text"));
    h.run_steps(3);
    let point = at(&h, 45.0, 195.0);
    click(&mut h, point);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().and_then(|d| d.index), Some(0), "the editor opened on the text");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::End);
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Home);
    h.run_steps(2);
    let align_by_focus = |h: &mut Harness<'static, PdfCraftApp>, choice: &str| {
        for label in ["Alignment", choice] {
            h.get_by_label(label).focus();
            h.run_steps(2);
            h.get_by_label(label).click();
            h.run_steps(3);
        }
    };
    let aligns = |h: &Harness<'static, PdfCraftApp>| match &added(h)[0].content {
        pdfcraft_engine::AddedContent::Text(t) => (t.align, t.aligns.clone()),
        _ => panic!(),
    };
    align_by_focus(&mut h, "Right align text");
    assert!(h.state().views[0].session.content.draft.is_some(), "the box stays open");
    assert_eq!(aligns(&h), (pdfcraft_engine::TextAlign::Left, vec![None, Some(pdfcraft_engine::TextAlign::Right)]));
    align_by_focus(&mut h, "Center text");
    assert!(h.state().views[0].session.content.draft.is_some(), "the box is still open");
    assert_eq!(aligns(&h), (pdfcraft_engine::TextAlign::Left, vec![None, Some(pdfcraft_engine::TextAlign::Center)]));
}

/// The same in an added text box: Redo after Undo puts the typing back in the box, and the
/// document's own Redo stays waiting.
#[test]
fn redo_after_undoing_typing_in_added_text_puts_it_back() {
    let mut h = harness();
    let rect = [40.0, 195.0, 240.0, 210.0];
    let text = pdfcraft_engine::AddedText { rect, text: "Reviewed".into(), ..Default::default() };
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::AddText { page: 0, text: text.clone() }));
    let bold = pdfcraft_engine::AddedText { bold: true, ..text };
    let ctx_h = h.ctx.clone();
    assert!(
        h.state_mut()
            .apply_edit(&ctx_h, pdfcraft_engine::Edit::UpdateContent { page: 0, index: 0, content: pdfcraft_engine::AddedContent::Text(bold) })
    );
    assert!(h.execute("edit.undo"));
    assert!(h.execute("edit.text"));
    h.run_steps(3);
    let point = at(&h, 45.0, 195.0);
    click(&mut h, point);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().and_then(|d| d.index), Some(0), "the editor opened on the text");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::End);
    h.event(egui::Event::Text(" twice".into()));
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(3);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().map(|d| d.text.as_str()), Some("Reviewed"));
    h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z);
    h.run_steps(3);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().map(|d| d.text.as_str()), Some("Reviewed twice"), "Redo puts the typing back");
    let s = h.state();
    let doc = s.session.get(s.views[0].id).unwrap();
    assert_eq!(doc.can_redo(), Some("Edit content"), "the document's Redo still waits");
}

/// Redo from the menu with retyping the page doesn't have yet in an added text box: the typing
/// stays in the box and the document's Redo waits (closing the box first wrote the typing, which
/// dropped that Redo). After Undo in the box, Redo from the menu puts the typing back there.
#[test]
fn redo_from_the_menu_with_retyping_in_the_box_keeps_the_documents_redo() {
    let mut h = harness();
    let rect = [40.0, 195.0, 240.0, 210.0];
    let text = pdfcraft_engine::AddedText { rect, text: "Reviewed".into(), ..Default::default() };
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::AddText { page: 0, text: text.clone() }));
    let bold = pdfcraft_engine::AddedText { bold: true, ..text };
    let ctx_h = h.ctx.clone();
    assert!(
        h.state_mut()
            .apply_edit(&ctx_h, pdfcraft_engine::Edit::UpdateContent { page: 0, index: 0, content: pdfcraft_engine::AddedContent::Text(bold) })
    );
    assert!(h.execute("edit.undo"));
    assert!(h.execute("edit.text"));
    h.run_steps(3);
    let point = at(&h, 45.0, 195.0);
    click(&mut h, point);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().and_then(|d| d.index), Some(0), "the editor opened on the text");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::End);
    h.event(egui::Event::Text(" twice".into()));
    h.run_steps(2);
    assert!(h.execute("edit.redo"));
    h.run_steps(3);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().map(|d| d.text.as_str()), Some("Reviewed twice"), "the typing stays in the box");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(3);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().map(|d| d.text.as_str()), Some("Reviewed"), "Undo takes it back in the box");
    assert!(h.execute("edit.redo"));
    h.run_steps(3);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().map(|d| d.text.as_str()), Some("Reviewed twice"), "Redo from the menu puts it back");
    let s = h.state();
    assert_eq!(s.session.get(s.views[0].id).unwrap().can_redo(), Some("Edit content"), "the document's Redo still waits");
}

/// Undo from the menu with retyping the page doesn't have yet in an added text box: the box takes
/// it back and stays open, and the document's waiting Redo stays.
#[test]
fn undo_from_the_menu_takes_back_retyping_in_the_added_text_box() {
    let mut h = harness();
    let rect = [40.0, 195.0, 240.0, 210.0];
    let text = pdfcraft_engine::AddedText { rect, text: "Reviewed".into(), ..Default::default() };
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::AddText { page: 0, text: text.clone() }));
    let bold = pdfcraft_engine::AddedText { bold: true, ..text };
    let ctx_h = h.ctx.clone();
    assert!(
        h.state_mut()
            .apply_edit(&ctx_h, pdfcraft_engine::Edit::UpdateContent { page: 0, index: 0, content: pdfcraft_engine::AddedContent::Text(bold) })
    );
    assert!(h.execute("edit.undo"));
    assert!(h.execute("edit.text"));
    h.run_steps(3);
    let point = at(&h, 45.0, 195.0);
    click(&mut h, point);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().and_then(|d| d.index), Some(0), "the editor opened on the text");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::End);
    h.event(egui::Event::Text(" twice".into()));
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Home);
    h.run_steps(2);
    assert!(h.state().views[0].session.content.draft.as_ref().unwrap().selection.is_some());
    h.event(egui::Event::PointerMoved(egui::pos2(10.0, 10.0)));
    h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("test-menu")));
    assert!(h.execute("edit.undo"));
    assert_eq!(
        h.state().views[0].session.content.draft.as_ref().unwrap().selection,
        None,
        "menu history clears the old byte range before the next frame"
    );
    h.run_steps(3);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().map(|d| d.text.as_str()), Some("Reviewed"), "Undo takes it back in the box");
    let s = h.state();
    assert_eq!(s.session.get(s.views[0].id).unwrap().can_redo(), Some("Edit content"), "the document's Redo still waits");
}

/// Redo from the menu after Undo in an added text box, with nothing for the document to redo: the
/// menu item follows the box's own Redo too, and puts the typing back.
#[test]
fn redo_from_the_menu_is_enabled_for_the_added_text_boxs_own_typing() {
    let mut h = harness();
    let rect = [40.0, 195.0, 240.0, 210.0];
    let text = pdfcraft_engine::AddedText { rect, text: "Reviewed".into(), ..Default::default() };
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::AddText { page: 0, text }));
    assert!(h.execute("edit.text"));
    h.run_steps(3);
    let point = at(&h, 45.0, 195.0);
    click(&mut h, point);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().and_then(|d| d.index), Some(0), "the editor opened on the text");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::End);
    h.event(egui::Event::Text(" twice".into()));
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(3);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().map(|d| d.text.as_str()), Some("Reviewed"), "Undo takes it back in the box");
    assert_eq!(h.state().session.get(h.state().views[0].id).unwrap().can_redo(), None, "the document has nothing to redo");
    // A range retained while the unfocused editor still showed its previous text.
    h.state_mut().views[0].session.content.draft.as_mut().unwrap().selection = Some(craft::text::ui::editor::TextSelection::new(0, 1));
    h.event(egui::Event::PointerMoved(egui::pos2(10.0, 10.0)));
    h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("test-menu")));
    assert!(h.execute("edit.redo"), "Redo is enabled for the box's own step");
    assert_eq!(
        h.state().views[0].session.content.draft.as_ref().unwrap().selection,
        None,
        "menu history clears the old byte range before the next frame"
    );
    h.run_steps(3);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().map(|d| d.text.as_str()), Some("Reviewed twice"), "Redo puts it back");
}

/// Saved added text of three lines aligned Left, Centre and Right: the centred line deleted
/// with its line break, then brought back with Ctrl+Z, is centred again, and Ctrl+Shift+Z deletes
/// it again. The box's history keeps only text, so the restored line took the first line's
/// alignment, and finishing the box would have saved that.
#[test]
fn undo_brings_a_deleted_line_of_added_text_back_with_its_alignment() {
    use pdfcraft_engine::TextAlign::{Center, Right};
    let mut h = harness();
    let rect = [40.0, 170.0, 240.0, 215.0];
    let aligns = vec![None, Some(Center), Some(Right)];
    let text = pdfcraft_engine::AddedText { rect, text: "A\nB\nC".into(), aligns: aligns.clone(), ..Default::default() };
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::AddText { page: 0, text }));
    assert!(h.execute("edit.text"));
    h.run_steps(3);
    // On the first line, at the top of the box.
    let point = at(&h, 45.0, 205.0);
    click(&mut h, point);
    let draft = |h: &Harness<'static, PdfCraftApp>| h.state().views[0].session.content.draft.clone().expect("the box is open");
    assert_eq!((draft(&h).text, draft(&h).style.aligns), ("A\nB\nC".to_string(), aligns.clone()), "the editor opened on the text");
    // Select the second line with its line break, and delete it.
    h.run_steps(2);
    // To the start of the first line, wherever the click put the caret.
    for _ in 0..3 {
        h.key_press(egui::Key::ArrowUp);
    }
    h.key_press(egui::Key::Home);
    h.run_steps(1);
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(1);
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::ArrowDown);
    h.key_press(egui::Key::Backspace);
    h.run_steps(2);
    assert_eq!((draft(&h).text, draft(&h).style.aligns), ("A\nC".to_string(), vec![None, Some(Right)]), "the centred line is gone");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(3);
    assert_eq!((draft(&h).text, draft(&h).style.aligns), ("A\nB\nC".to_string(), aligns), "Undo brings it back centred");
    h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z);
    h.run_steps(3);
    assert_eq!((draft(&h).text, draft(&h).style.aligns), ("A\nC".to_string(), vec![None, Some(Right)]), "Redo deletes it again");
}

/// Typing in tab A's added text box, the same text opened in tab B, then back to A: Edit ▸ Undo
/// takes the typing back in A's box, which stays open.
#[test]
fn undo_after_a_round_trip_through_another_tab_takes_back_added_text_typing() {
    let mut h = harness();
    let ctx_h = h.ctx.clone();
    h.state_mut().open_bytes(&ctx_h, "copy.pdf", None, include_bytes!("../data/form.pdf").to_vec()).unwrap();
    h.run_steps(4);
    let text = pdfcraft_engine::AddedText { rect: [40.0, 195.0, 240.0, 210.0], text: "Reviewed".into(), ..Default::default() };
    let open_in = |h: &mut Harness<'static, PdfCraftApp>, tab: usize| {
        h.state_mut().active = Some(tab);
        h.run_steps(2);
        assert!(h.execute("edit.text"));
        h.run_steps(3);
        let r = h.state().views[tab].page_screen_rect(0).expect("on screen");
        let k = r.width() / 300.0;
        click(h, r.min + egui::vec2(45.0 * k, 195.0 * k));
        assert_eq!(h.state().views[tab].session.content.draft.as_ref().and_then(|d| d.index), Some(0), "the editor opened on the text");
    };
    for tab in [0, 1] {
        h.state_mut().active = Some(tab);
        let ctx_h = h.ctx.clone();
        assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::AddText { page: 0, text: text.clone() }));
    }
    open_in(&mut h, 0);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::End);
    h.event(egui::Event::Text(" twice".into()));
    h.run_steps(2);
    open_in(&mut h, 1);
    h.state_mut().active = Some(0);
    h.run_steps(3);
    let draft = |h: &Harness<'static, PdfCraftApp>| h.state().views[0].session.content.draft.as_ref().map(|d| d.text.clone());
    assert_eq!(draft(&h).as_deref(), Some("Reviewed twice"), "A's box is still open with the typing");
    assert!(h.execute("edit.undo"));
    h.run_steps(3);
    assert_eq!(draft(&h).as_deref(), Some("Reviewed"), "Undo takes the typing back in A's box");
}

/// Edit ▸ Undo chosen in the same frame as the switch back to tab A's added text box, before it
/// is drawn again: the shared text box still holds tab B's history, from a box on other text, so
/// A's box claims its own back before stepping.
#[test]
fn undo_in_the_frame_of_the_switch_back_takes_back_added_text_typing() {
    let mut h = harness();
    let ctx_h = h.ctx.clone();
    h.state_mut().open_bytes(&ctx_h, "copy.pdf", None, include_bytes!("../data/form.pdf").to_vec()).unwrap();
    h.run_steps(4);
    let rect = [40.0, 195.0, 240.0, 210.0];
    for (tab, text) in [(0, "Reviewed"), (1, "Approved")] {
        h.state_mut().active = Some(tab);
        let text = pdfcraft_engine::AddedText { rect, text: text.into(), ..Default::default() };
        let ctx_h = h.ctx.clone();
        assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::AddText { page: 0, text }));
    }
    let open_in = |h: &mut Harness<'static, PdfCraftApp>, tab: usize| {
        h.state_mut().active = Some(tab);
        h.run_steps(2);
        assert!(h.execute("edit.text"));
        h.run_steps(3);
        let r = h.state().views[tab].page_screen_rect(0).expect("on screen");
        let k = r.width() / 300.0;
        click(h, r.min + egui::vec2(45.0 * k, 195.0 * k));
        assert_eq!(h.state().views[tab].session.content.draft.as_ref().and_then(|d| d.index), Some(0), "the editor opened on the text");
    };
    open_in(&mut h, 0);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::End);
    h.event(egui::Event::Text(" twice".into()));
    h.run_steps(2);
    open_in(&mut h, 1);
    // Back to A and Undo at once: no frame draws A's box in between.
    h.state_mut().active = Some(0);
    assert!(h.execute("edit.undo"));
    h.run_steps(3);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().map(|d| d.text.as_str()), Some("Reviewed"), "Undo takes the typing back in A's box");
}

/// Typing in open added text, then Bold: two steps (#9549). The first Undo takes back the bold and keeps the typing;
/// the second takes back the typing. The restyle used to write the typing with it as one step.
#[test]
fn restyling_open_added_text_after_typing_undoes_on_its_own() {
    let mut h = harness();
    let rect = [40.0, 195.0, 240.0, 210.0];
    let text = pdfcraft_engine::AddedText { rect, text: "Reviewed".into(), ..Default::default() };
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::AddText { page: 0, text }));
    assert!(h.execute("edit.text"));
    h.run_steps(3);
    let point = at(&h, 45.0, 195.0);
    click(&mut h, point);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().and_then(|d| d.index), Some(0), "the editor opened on the text");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::End);
    h.event(egui::Event::Text(" twice".into()));
    h.run_steps(2);
    h.get_by_label("Bold").click();
    h.run_steps(4);
    let item = |h: &Harness<'static, PdfCraftApp>| {
        let pdfcraft_engine::AddedContent::Text(now) = &added(h)[0].content else { panic!() };
        (now.text.clone(), now.bold)
    };
    assert_eq!(item(&h), ("Reviewed twice".to_string(), true), "typed and bold");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(4);
    assert_eq!(item(&h), ("Reviewed twice".to_string(), false), "the first Undo takes back the bold and keeps the typing");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(4);
    assert_eq!(item(&h).0, "Reviewed", "the second Undo takes back the typing");
}

/// Typing on the second line of open added text, then that line right-aligned: the first Undo takes back the
/// alignment and keeps the typing. The typing step took the box's alignments after the pick, so the Undo kept the line
/// right-aligned (#9549 review).
#[test]
fn a_line_aligned_after_typing_undoes_on_its_own() {
    let mut h = harness();
    let rect = [40.0, 195.0, 240.0, 220.0];
    let text = pdfcraft_engine::AddedText { rect, text: "Line one\nLine two".into(), ..Default::default() };
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::AddText { page: 0, text }));
    assert!(h.execute("edit.text"));
    h.run_steps(3);
    let point = at(&h, 45.0, 195.0);
    click(&mut h, point);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().and_then(|d| d.index), Some(0), "the editor opened on the text");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::End);
    h.event(egui::Event::Text(" more".into()));
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Home);
    h.run_steps(2);
    let button = h.get_by_label("Alignment").rect().center();
    click(&mut h, button);
    let item = h.get_by_label("Right align text").rect().center();
    click(&mut h, item);
    let now = |h: &Harness<'static, PdfCraftApp>| match &added(h)[0].content {
        pdfcraft_engine::AddedContent::Text(t) => (t.text.clone(), t.aligns.contains(&Some(pdfcraft_engine::TextAlign::Right))),
        _ => panic!(),
    };
    assert_eq!(now(&h), ("Line one\nLine two more".to_string(), true), "typed and right-aligned");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(4);
    assert_eq!(now(&h), ("Line one\nLine two more".to_string(), false), "the first Undo takes back the alignment and keeps the typing");
}

/// Retyping taken back with Ctrl+Z, then Bold picked with the added text box still open: the
/// restyle is applied in place and the page has the box's text, so neither Ctrl+Shift+Z nor the
/// menu's Redo may bring the undone retyping back on top of the bold (CodeRabbit on a33a8bba).
#[test]
fn redo_after_restyling_open_added_text_never_brings_back_typing_undone_before_it() {
    for route in ["key", "menu"] {
        let mut h = harness();
        let rect = [40.0, 195.0, 240.0, 210.0];
        let text = pdfcraft_engine::AddedText { rect, text: "Reviewed".into(), ..Default::default() };
        let ctx_h = h.ctx.clone();
        assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::AddText { page: 0, text }));
        assert!(h.execute("edit.text"));
        h.run_steps(3);
        let point = at(&h, 45.0, 195.0);
        click(&mut h, point);
        assert_eq!(h.state().views[0].session.content.draft.as_ref().and_then(|d| d.index), Some(0), "the editor opened on the text");
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::End);
        h.event(egui::Event::Text(" twice".into()));
        h.run_steps(2);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
        h.run_steps(3);
        assert_eq!(h.state().views[0].session.content.draft.as_ref().map(|d| d.text.as_str()), Some("Reviewed"), "{route}: taken back");
        h.get_by_label("Bold").click();
        h.run_steps(4);
        let pdfcraft_engine::AddedContent::Text(now) = &added(&h)[0].content else { panic!() };
        assert!(now.bold, "{route}: the bold is applied to the item");
        assert!(h.state().views[0].session.content.draft.is_some(), "{route}: the box stays open");
        if route == "key" {
            h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z);
        } else {
            // The menu item is off: neither the document nor the box has a Redo.
            assert!(!h.execute("edit.redo"), "menu: Redo is refused, there is nothing to redo");
        }
        h.run_steps(3);
        let draft = h.state().views[0].session.content.draft.as_ref().map(|d| d.text.clone());
        assert_eq!(draft.as_deref(), Some("Reviewed"), "{route}: the retyping undone before the bold comes back in the box");
        let pdfcraft_engine::AddedContent::Text(now) = &added(&h)[0].content else { panic!() };
        assert_eq!(now.text, "Reviewed", "{route}: nor in the document");
    }
}

/// Redo with an added text box open and unchanged reaches the document's waiting Redo, even when
/// the box's text ends in a space: closing the unchanged box writes nothing, so it can't clear
/// that Redo first.
#[test]
fn redo_with_an_unchanged_box_open_redoes_the_document() {
    let mut h = harness();
    let rect = [40.0, 195.0, 240.0, 210.0];
    let text = pdfcraft_engine::AddedText { rect, text: "Reviewed ".into(), ..Default::default() };
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::AddText { page: 0, text }));
    let pdfcraft_engine::AddedContent::Text(saved) = added(&h)[0].content.clone() else { panic!() };
    assert_eq!(saved.text, "Reviewed ", "the trailing space is kept");
    let bold = pdfcraft_engine::AddedText { bold: true, ..saved };
    let ctx_h = h.ctx.clone();
    assert!(
        h.state_mut()
            .apply_edit(&ctx_h, pdfcraft_engine::Edit::UpdateContent { page: 0, index: 0, content: pdfcraft_engine::AddedContent::Text(bold) })
    );
    assert!(h.execute("edit.undo"));
    assert!(h.execute("edit.text"));
    h.run_steps(3);
    let point = at(&h, 45.0, 195.0);
    click(&mut h, point);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().and_then(|d| d.index), Some(0), "the editor opened on the text");
    h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z);
    h.run_steps(4);
    let pdfcraft_engine::AddedContent::Text(now) = &added(&h)[0].content else { panic!() };
    assert!(now.bold, "the waiting Redo was redone");
    assert!(h.state().views[0].session.content.draft.is_none(), "the box closed with the step");
}

/// Two copies of a document, the same added text open in each: the boxes share one Undo history,
/// so typing taken back with Undo in one tab came back with Redo in the other.
#[test]
fn typing_in_one_tab_never_reaches_another_tabs_added_text() {
    let mut h = harness();
    let ctx_h = h.ctx.clone();
    h.state_mut().open_bytes(&ctx_h, "copy.pdf", None, include_bytes!("../data/form.pdf").to_vec()).unwrap();
    h.run_steps(4);
    let text = pdfcraft_engine::AddedText { rect: [40.0, 195.0, 240.0, 210.0], text: "Reviewed".into(), ..Default::default() };
    let open_in = |h: &mut Harness<'static, PdfCraftApp>, tab: usize| {
        h.state_mut().active = Some(tab);
        h.run_steps(2);
        assert!(h.execute("edit.text"));
        h.run_steps(3);
        let r = h.state().views[tab].page_screen_rect(0).expect("on screen");
        let k = r.width() / 300.0;
        click(h, r.min + egui::vec2(45.0 * k, 195.0 * k));
        assert_eq!(h.state().views[tab].session.content.draft.as_ref().and_then(|d| d.index), Some(0), "the editor opened on the text");
    };
    for tab in [0, 1] {
        h.state_mut().active = Some(tab);
        let ctx_h = h.ctx.clone();
        assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::AddText { page: 0, text: text.clone() }));
    }
    open_in(&mut h, 1);
    open_in(&mut h, 0);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::End);
    h.event(egui::Event::Text(" secret".into()));
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(3);
    assert_eq!(h.state().views[0].session.content.draft.as_ref().map(|d| d.text.as_str()), Some("Reviewed"), "taken back");
    h.state_mut().active = Some(1);
    h.run_steps(3);
    h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z);
    h.run_steps(3);
    assert_eq!(h.state().views[1].session.content.draft.as_ref().map(|d| d.text.as_str()), Some("Reviewed"), "the other tab's typing stays out");
}

/// Out-of-page editing grips do not turn the invisible image body into a context-menu target.
#[test]
fn image_context_menu_requires_visible_body_even_when_the_frame_crosses_the_page() {
    for visible in [false, true] {
        let mut h = harness();
        assert!(h.execute("edit.edit_text"));
        h.run_steps(2);
        let mut png = Vec::new();
        image::RgbImage::from_pixel(20, 20, image::Rgb([200, 30, 30]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let ctx_h = h.ctx.clone();
        h.state_mut().add_image(&ctx_h, "edge.png".into(), png);
        h.run_steps(3);
        let image = match &added(&h)[0].content {
            pdfcraft_engine::AddedContent::Image(i) => pdfcraft_engine::AddedImage { rect: [260.0, 150.0, 340.0, 230.0], ..i.clone() },
            _ => panic!("added an image"),
        };
        let ctx_h = h.ctx.clone();
        assert!(
            h.state_mut()
                .apply_edit(&ctx_h, pdfcraft_engine::Edit::UpdateContent { page: 0, index: 0, content: pdfcraft_engine::AddedContent::Image(image) })
        );
        h.run_steps(3);
        h.state_mut().views[0].session.image_selection = Some(pdfcraft_ui_egui::ImageSelection::at(0, 0));
        let x = if visible { 280.0 } else { 320.0 };
        let point = item_on_screen(&h, [x, 190.0, x, 190.0]).center();
        assert_eq!(h.state().views[0].page_screen_rect(0).unwrap().contains(point), visible);
        h.hover_at(point);
        h.run_steps(1);
        h.event(egui::Event::PointerButton { pos: point, button: egui::PointerButton::Secondary, pressed: true, modifiers: Default::default() });
        h.event(egui::Event::PointerButton { pos: point, button: egui::PointerButton::Secondary, pressed: false, modifiers: Default::default() });
        h.run_steps(2);
        // Flip horizontal also appears in the persistent sidebar; Arrange image is menu-only.
        assert_eq!(h.query_all_by_label("Arrange image").next().is_some(), visible, "image menu requires visible body");
    }
}

/// Added text, typed and selected with Done.
fn selected_added_text() -> Harness<'static, PdfCraftApp> {
    let mut h = harness();
    assert!(h.execute("edit.text"));
    h.run_steps(2);
    let p = at(&h, 40.0, 300.0);
    click(&mut h, p);
    h.event(egui::Event::Text("Reviewed".into()));
    h.run_steps(2);
    h.get_by_label("Done adding text").click();
    h.run_steps(5);
    assert_eq!(h.state().views[0].session.content.selected, Some((0, 0)));
    h
}

/// Delete and Escape with a dialog open are the dialog's: the added text selected behind it stays
/// and stays selected. Delete removed it, and Escape deselected it as it closed the dialog.
#[test]
fn delete_and_escape_under_a_dialog_leave_the_selected_added_text() {
    for key in [egui::Key::Delete, egui::Key::Escape] {
        let mut h = selected_added_text();
        crate::support::open_shortcuts_from_the_help_menu(&mut h);
        h.key_press(key);
        h.run_steps(3);
        assert_eq!(added(&h).len(), 1, "{key:?} under a dialog deletes nothing");
        assert_eq!(h.state().views[0].session.content.selected, Some((0, 0)), "{key:?}: still selected");
        assert_eq!(!crate::support::shortcuts_open(&h), key == egui::Key::Escape, "{key:?}: only Escape closes it");
    }
}

/// Escape on a new box adds nothing, and a press on the page's background keeps the typed text as
/// one item: the editor is told `esc_commits(false)`.
#[test]
fn an_escape_on_a_new_box_adds_nothing_and_a_background_press_commits_one_text() {
    let mut h = harness();
    assert!(h.execute("edit.text"));
    h.run_steps(2);
    let p = at(&h, 40.0, 300.0);
    click(&mut h, p);
    h.event(egui::Event::Text("Dropped".into()));
    h.run_steps(2);
    assert!(h.state().views[0].session.content.draft.is_some(), "the box is open");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().views[0].session.content.draft.is_none(), "Escape closes the box");
    assert!(added(&h).is_empty(), "Escape saves nothing");
    click(&mut h, p);
    h.event(egui::Event::Text("Kept".into()));
    h.run_steps(2);
    let elsewhere = at(&h, 40.0, 100.0);
    click(&mut h, elsewhere);
    assert_eq!(texts(&h), vec!["Kept".to_string()], "the background press commits the typed text once");
}

/// The Escape that closes a dialog opened from a menu while added text is being typed is the
/// dialog's: the typing stays, in the editor or added to the page. It was thrown away.
#[test]
fn escape_closing_a_dialog_over_added_text_being_typed_keeps_the_typing() {
    let mut h = harness();
    assert!(h.execute("edit.text"));
    h.run_steps(2);
    let p = at(&h, 40.0, 300.0);
    click(&mut h, p);
    h.event(egui::Event::Text("Reviewed".into()));
    h.run_steps(2);
    assert!(h.state().views[0].session.content.draft.is_some(), "the editor is open");
    crate::support::open_shortcuts_from_the_help_menu(&mut h);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(!crate::support::shortcuts_open(&h), "Escape closes the dialog");
    let open = h.state().views[0].session.content.draft.as_ref().is_some_and(|d| d.text.contains("Reviewed"));
    let added = added(&h).iter().any(|a| matches!(&a.content, pdfcraft_engine::AddedContent::Text(t) if t.text.contains("Reviewed")));
    assert!(open || added, "the typing stays");
}
