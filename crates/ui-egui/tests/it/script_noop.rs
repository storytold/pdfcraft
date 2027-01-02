//! Format text ▸ Superscript and Subscript on an open paragraph: with nothing to raise or lower
//! (only a space selected) they must not rewrite hidden source text; on hidden text they raise it
//! and show it; on a superscript another program wrote they show pressed.
use crate::support::AppHarness as _;
use egui::accesskit::Toggled;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use pdfcraft_render::{PageRenderer, RenderRequest};
use std::sync::Arc;

fn hidden_text() -> Vec<u8> {
    page("BT /F1 24 Tf 3 Tr 40 150 Td (Q QQ) Tj ET")
}

/// A 300 × 300 pt page drawing `body` in Helvetica as `/F1`.
fn page(body: &str) -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".to_owned(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()),
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
    for offset in offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    bytes
}

fn pixels(bytes: Arc<Vec<u8>>) -> Vec<u8> {
    let mut renderer = PageRenderer::new(bytes, Default::default());
    let rendered = renderer.render(RenderRequest { page: 0, scale: 1.0, ..Default::default() });
    assert!(rendered.error.is_none(), "{:?}", rendered.error);
    rendered.rgba.to_vec()
}

#[test]
fn script_buttons_with_nothing_to_raise_leave_hidden_text_bytes_history_and_saved_pixels_unchanged() {
    for button in ["Superscript", "Subscript"] {
        let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
            crate::support::install_runtime(&cc.egui_ctx);
            {
                let mut app = crate::control::new_app();
                app.set_option(&egui::Context::default(), "language", "en").unwrap();
                app.open_bytes(&egui::Context::default(), "hidden.pdf", None, hidden_text()).unwrap();
                app
            }
        });
        // Format text in the Edit panel: this tests the panel's own controls, which the format bar also shows.
        h.set_option("format-bar", "false").unwrap();
        h.run_steps(4);
        assert!(h.execute("edit.edit_text"));
        h.run_steps(3);
        let id = h.state().views[0].id;
        let block = h.state().session.get(id).unwrap().text_blocks(0).remove(0);
        assert_eq!(block.text, "Q QQ");
        let page = h.state().views[0].page_screen_rect(0).unwrap();
        let x = (block.rect[0] + block.rect[2]) as f32 / 2.0;
        let y = (block.rect[1] + block.rect[3]) as f32 / 2.0;
        let at = egui::pos2(page.left() + x / 300.0 * page.width(), page.top() + (300.0 - y) / 300.0 * page.height());
        h.hover_at(at);
        h.run_steps(1);
        h.drag_at(at);
        h.run_steps(1);
        h.drop_at(at);
        h.run_steps(3);
        // Select the space the way a person does: Home, one step right, Shift+Right.
        h.key_press(egui::Key::Home);
        h.run_steps(1);
        h.key_press(egui::Key::ArrowRight);
        h.run_steps(1);
        h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::ArrowRight);
        h.run_steps(1);
        let before = h.state().session.get(id).unwrap().bytes.clone();
        assert!(h.state().session.get(id).unwrap().can_undo().is_none());
        h.get_by_label(button).click();
        h.run_steps(4);
        let saved = h.state_mut().session.save_bytes(id).unwrap();
        assert_eq!(pixels(saved.clone()), pixels(before.clone()), "{button} must preserve hidden text after saving");
        let doc = h.state().session.get(id).unwrap();
        assert_eq!(doc.bytes.as_ref(), before.as_ref(), "nothing to change must leave source bytes untouched");
        assert!(doc.can_undo().is_none(), "nothing to change must not create an edit");
        let mut reopened = crate::control::new_app();
        reopened.open_bytes(&egui::Context::default(), "reopened.pdf", None, saved.as_ref().clone()).unwrap();
        assert_eq!(reopened.session.get(reopened.views[0].id).unwrap().text_blocks(0)[0].text, "Q QQ");
    }
}

/// Opens a page drawing `body` with Edit a PDF's text tool on its first paragraph, clicked open.
fn open_editor(body: &str) -> (Harness<'static, pdfcraft_ui_egui::PdfCraftApp>, pdfcraft_engine::DocId) {
    let bytes = page(body);
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "page.pdf", None, bytes.clone()).unwrap();
        app
    });
    // Format text in the Edit panel: Superscript is the panel's, and on the format bar only through All text formatting.
    h.set_option("format-bar", "false").unwrap();
    h.run_steps(4);
    assert!(h.execute("edit.edit_text"));
    h.run_steps(3);
    let id = h.state().views[0].id;
    let block = h.state().session.get(id).unwrap().text_blocks(0).remove(0);
    let page = h.state().views[0].page_screen_rect(0).unwrap();
    let x = (block.rect[0] + block.rect[2]) as f32 / 2.0;
    let y = (block.rect[1] + block.rect[3]) as f32 / 2.0;
    let at = egui::pos2(page.left() + x / 300.0 * page.width(), page.top() + (300.0 - y) / 300.0 * page.height());
    h.hover_at(at);
    h.run_steps(1);
    h.drag_at(at);
    h.run_steps(1);
    h.drop_at(at);
    h.run_steps(3);
    assert!(h.state().views[0].session.line_editor.is_some(), "the paragraph is open");
    (h, id)
}

/// The rise and size of the first run showing `word`.
fn run_of(h: &Harness<'static, pdfcraft_ui_egui::PdfCraftApp>, id: pdfcraft_engine::DocId, word: &str) -> (f64, f64) {
    let lines = h.state().session.get(id).unwrap().text_lines(0);
    let line = lines.iter().find(|l| l.text.contains(word)).unwrap_or_else(|| panic!("no run shows {word:?}: {lines:?}"));
    (line.rise(), line.size)
}

/// Superscript on hidden (`3 Tr`) text raises it, and the rewrite shows it, as any edit of
/// hidden text does: the characters stay, and it is one undoable Edit text step.
#[test]
fn superscript_on_hidden_text_raises_it_and_shows_it() {
    let (mut h, id) = open_editor("BT /F1 24 Tf 3 Tr 40 150 Td (Q QQ) Tj ET");
    // Select "QQ": Home, two steps right, Shift+End.
    h.key_press(egui::Key::Home);
    h.run_steps(1);
    for _ in 0..2 {
        h.key_press(egui::Key::ArrowRight);
        h.run_steps(1);
    }
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::End);
    h.run_steps(1);
    h.get_by_label("Superscript").click();
    h.run_steps(4);
    let doc = h.state().session.get(id).unwrap();
    assert_eq!(doc.can_undo(), Some("Edit text"));
    let blocks = doc.text_blocks(0);
    assert_eq!(blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>().concat().replace(' ', ""), "QQQ", "the characters stay: {blocks:?}");
    assert!(blocks.iter().all(|b| !b.invisible), "the rewritten text is shown: {blocks:?}");
    let (rise, size) = run_of(&h, id, "QQ");
    assert!(rise > 0.0 && size < 24.0, "raised and smaller: rise {rise}, size {size}");
}

/// A superscript another program wrote (a 14 pt `2` drawn with `8 Ts` after 24 pt text) shows
/// Superscript pressed and Subscript not, and pressing Superscript puts it back on the baseline at
/// the size around it.
#[test]
fn a_superscript_another_program_wrote_shows_pressed_and_goes_back_on_the_baseline() {
    let (mut h, id) = open_editor("BT /F1 24 Tf 40 150 Td (x) Tj /F1 14 Tf 8 Ts (2) Tj ET");
    // Select the "2": End, Shift+Left.
    h.key_press(egui::Key::End);
    h.run_steps(1);
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::ArrowLeft);
    h.run_steps(2);
    let toggled = |h: &Harness<'static, pdfcraft_ui_egui::PdfCraftApp>, label: &str| h.get_by_label(label).accesskit_node().toggled();
    assert_eq!(toggled(&h, "Superscript"), Some(Toggled::True), "the raised run shows as superscript");
    assert_ne!(toggled(&h, "Subscript"), Some(Toggled::True), "Subscript is not pressed");
    h.get_by_label("Superscript").click();
    h.run_steps(4);
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), Some("Edit text"));
    let (rise, size) = run_of(&h, id, "2");
    assert!(rise.abs() < 1e-6 && (size - 24.0).abs() < 1e-6, "back on the baseline at 24 pt: rise {rise}, size {size}");
}
