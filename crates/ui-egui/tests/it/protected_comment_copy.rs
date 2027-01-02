//! Keyboard and Edit menu access to the existing Copy comment action in copy-restricted PDFs.

use crate::support::{self, AppHarness as _, RecordingClipboard};
use egui::{Event, PointerButton, Pos2, pos2};
use egui_kittest::{
    Harness,
    kittest::{NodeT as _, Queryable as _},
};
use pdfcraft_ui_egui::PdfCraftApp;

fn page(annots: &[String]) -> Vec<u8> {
    page_of("BT /F1 14 Tf 20 150 Td (Alpha beta gamma) Tj 0 -24 Td (Delta epsilon) Tj ET", annots)
}

/// [`page`] with `content` as its content stream.
fn page_of(content: &str, annots: &[String]) -> Vec<u8> {
    let refs: String = (0..annots.len()).map(|k| format!("{} 0 R ", 6 + k)).collect();
    let objects: String =
        annots.iter().enumerate().map(|(k, a)| format!("{} 0 obj << /Type /Annot /F 4 /C [1 1 0] {a} >> endobj\n", 6 + k)).collect();
    format!(
        "%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [{refs}] >> endobj
4 0 obj << /Length {} >> stream
{content}
endstream endobj
5 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> endobj
{objects}trailer << /Root 1 0 R >>
%%EOF",
        content.len()
    )
    .into_bytes()
}

/// A highlight with `quads` (x1 y1 x2 y2 boxes, one per marked line) and an optional note.
fn highlight(boxes: &[[f32; 4]], note: Option<&str>) -> String {
    let quads: Vec<String> = boxes.iter().map(|[x1, y1, x2, y2]| format!("{x1} {y2} {x2} {y2} {x1} {y1} {x2} {y1}")).collect();
    let top = boxes.iter().map(|b| b[3]).fold(0.0, f32::max);
    let (bottom, right) = (boxes.iter().map(|b| b[1]).fold(f32::MAX, f32::min), boxes.iter().map(|b| b[2]).fold(0.0, f32::max));
    let note = note.map(|n| format!(" /Contents ({n})")).unwrap_or_default();
    format!("/Subtype /Highlight /Rect [18 {bottom} {right} {top}] /QuadPoints [{}]{note}", quads.join(" "))
}

/// "Alpha" on the first line: the word beside it, "beta", starts past x = 59.
const ALPHA: [f32; 4] = [18.0, 146.0, 56.0, 164.0];
fn harness(bytes: Vec<u8>, clipboard: &RecordingClipboard) -> Harness<'static, PdfCraftApp> {
    let clipboard = clipboard.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        support::install_runtime(&cc.egui_ctx);
        {
            let mut app = support::app_with_clipboard(clipboard);
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "marks.pdf", None, bytes).expect("opens");
            app.set_option(&egui::Context::default(), "left", "closed").unwrap();
            app.set_option(&egui::Context::default(), "panel", "comments").unwrap();
            app.set_option(&egui::Context::default(), "quick", "select").unwrap();
            app
        }
    });
    support::wait_until(&mut h, "the page's text layer", |app| app.views[0].glyph_screen_pos(0, 0).is_some() && !app.render_pending());
    h
}

fn at(h: &Harness<'static, PdfCraftApp>, x: f32, y: f32) -> Pos2 {
    let r = h.state().views[0].page_screen_rect(0).expect("page 1 on screen");
    pos2(r.left() + x / 300.0 * r.width(), r.top() + (200.0 - y) / 200.0 * r.height())
}

fn click(h: &mut Harness<'static, PdfCraftApp>, p: Pos2, button: PointerButton) {
    h.hover_at(p);
    h.run_steps(1);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: p, button, pressed, modifiers: Default::default() });
        h.run_steps(1);
    }
    h.run_steps(3);
}

const BOX: &str = "/Subtype /Square /Rect [150 100 200 130] /Contents (Remember this)";

fn protected_page(annots: &[String]) -> Vec<u8> {
    crate::editing::encrypted(page(annots), pdfcraft_cos::Algorithm::Aes256, "", "owner", -1 ^ 0b1_0000)
}

fn copy_shortcut(h: &mut Harness<'static, PdfCraftApp>) {
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::C);
    h.run_steps(4);
}

fn assert_annotation_copy(h: &Harness<'static, PdfCraftApp>, clipboard: &RecordingClipboard, note: Option<&str>) {
    let clip = h.state().comment_clipboard.as_ref().expect("annotation copied");
    assert_eq!(clip.count, 1);
    let copied = clipboard.copied().expect("XFDF written to clipboard");
    assert_eq!(copied, clip.xfdf);
    assert_eq!(pdfcraft_engine::comment_count(&copied), 1);
    if let Some(note) = note {
        assert!(copied.contains(note));
    }
    assert!(!copied.contains("Alpha beta gamma"), "page text must not be copied");
}

#[test]
fn protected_highlight_shortcut_copies_annotation_not_page_text() {
    for note in [Some("Check this"), None] {
        let clipboard = RecordingClipboard::default();
        let mut h = harness(protected_page(&[highlight(&[ALPHA], note)]), &clipboard);
        let point = at(&h, 30.0, 155.0);
        click(&mut h, point, PointerButton::Primary);
        assert!(h.state().views[0].session.comments.primary().is_some());
        assert!(!h.state().session.get(h.state().views[0].id).unwrap().allows_copying());
        copy_shortcut(&mut h);
        assert_annotation_copy(&h, &clipboard, note);
    }
}

#[test]
fn unrestricted_highlight_shortcut_still_copies_annotation() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[highlight(&[ALPHA], Some("Check this"))]), &clipboard);
    let point = at(&h, 30.0, 155.0);
    click(&mut h, point, PointerButton::Primary);
    assert!(h.state().views[0].session.comments.primary().is_some());
    copy_shortcut(&mut h);
    assert_annotation_copy(&h, &clipboard, Some("Check this"));
}

#[test]
fn protected_mixed_text_selection_does_not_copy() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(protected_page(&[highlight(&[ALPHA], Some("Check this"))]), &clipboard);
    let point = at(&h, 30.0, 155.0);
    click(&mut h, point, PointerButton::Primary);
    h.state_mut().views[0].select_text(0, 0, 5);
    assert!(h.state().views[0].session.comments.primary().is_some());
    assert!(h.state().views[0].selected_text().is_some_and(|text| !text.is_empty()));
    copy_shortcut(&mut h);
    assert!(clipboard.writes().is_empty());
    assert!(h.state().comment_clipboard.is_none());
}

#[test]
fn protected_mixed_object_selection_does_not_copy() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(protected_page(&[BOX.to_owned()]), &clipboard);
    assert!(h.execute("edit.edit_text"));
    h.run_steps(4);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(4);
    assert!(h.query_all_by_label_contains("object selected").next().is_some() || h.query_all_by_label_contains("objects selected").next().is_some());
    h.state_mut().views[0].session.comments.select_keys(&[(0, 0)]);
    assert!(h.state().views[0].session.comments.primary().is_some());
    copy_shortcut(&mut h);
    assert!(clipboard.writes().is_empty());
    assert!(h.state().object_clipboard.is_none());
}

#[test]
fn protected_mixed_image_selection_does_not_copy() {
    let clipboard = RecordingClipboard::default();
    let content = "BT /F1 14 Tf 20 150 Td (Alpha beta gamma) Tj ET q 30 0 0 30 90 40 cm /Im Do Q";
    let pdf = String::from_utf8(page_of(content, &[BOX.to_owned()]))
        .unwrap()
        .replace("/Resources << /Font << /F1 5 0 R >> >>", "/Resources << /Font << /F1 5 0 R >> /XObject << /Im 90 0 R >> >>")
        .replace("trailer", "90 0 obj << /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /ASCIIHexDecode /Length 7 >> stream\nff0000>\nendstream endobj\ntrailer");
    let mut h = harness(crate::editing::encrypted(pdf.into_bytes(), pdfcraft_cos::Algorithm::Aes256, "", "owner", -1 ^ 0b1_0000), &clipboard);
    assert!(h.execute("edit.edit_text"));
    h.run_steps(4);
    assert_eq!(h.state().session.get(h.state().views[0].id).unwrap().page_images(0).len(), 1);
    h.state_mut().views[0].session.image_selection = Some(pdfcraft_ui_egui::ImageSelection::at(0, 0));
    h.state_mut().views[0].session.comments.select_keys(&[(0, 0)]);
    assert!(h.state().views[0].session.comments.primary().is_some());
    copy_shortcut(&mut h);
    assert!(clipboard.writes().is_empty());
    assert!(h.state().comment_clipboard.is_none());
}

#[test]
fn protected_selected_comment_enables_edit_menu_copy() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(protected_page(&[BOX.to_owned()]), &clipboard);
    let point = at(&h, 170.0, 115.0);
    click(&mut h, point, PointerButton::Primary);
    assert!(h.state().views[0].session.comments.primary().is_some());
    support::open_menu(&mut h, "Edit");
    let row = support::menu_row(&h, "Copy");
    assert!(!row.accesskit_node().is_disabled());
    row.click();
    h.run_steps(4);
    assert_annotation_copy(&h, &clipboard, Some("Remember this"));
}

#[test]
fn protected_selected_comment_does_not_enable_copy_while_preparing_form() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(protected_page(&[BOX.to_owned()]), &clipboard);
    let point = at(&h, 170.0, 115.0);
    click(&mut h, point, PointerButton::Primary);
    assert!(h.execute("form.prepare"));
    h.run_steps(3);
    assert!(h.state().is_preparing());
    assert!(h.state().views[0].session.comments.primary().is_some());
    support::open_menu(&mut h, "Edit");
    assert!(support::menu_row(&h, "Copy").accesskit_node().is_disabled());
    assert!(clipboard.writes().is_empty());
}
