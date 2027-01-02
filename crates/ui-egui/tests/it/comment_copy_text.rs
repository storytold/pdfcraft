//! "Copy text" on a text markup without a note copies the page text the mark covers, from the page's
//! menu and the Comments panel's card menu; a note is copied as it is; nothing to copy writes nothing.

use crate::support::{self, AppHarness as _, RecordingClipboard};
use egui::{Event, PointerButton, Pos2, pos2};
use egui_kittest::{
    Harness,
    kittest::{NodeT as _, Queryable as _},
};
use pdfcraft_ui_egui::PdfCraftApp;

/// One 300×200 page: "Alpha beta gamma" over "Delta epsilon", each line its own text run, with
/// `annots` (each a highlight dictionary body) as its annotations.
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
/// The whole first line.
const LINE_1: [f32; 4] = [18.0, 146.0, 200.0, 164.0];
/// "Delta" on the second line; "epsilon" starts past x = 56.
const DELTA: [f32; 4] = [18.0, 122.0, 54.0, 140.0];
/// Blank page below the text.
const BLANK: [f32; 4] = [18.0, 40.0, 100.0, 60.0];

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

/// Right-click the mark at page point (x, y): selects it and opens the page's menu.
fn open_page_menu(h: &mut Harness<'static, PdfCraftApp>, x: f32, y: f32) {
    let p = at(h, x, y);
    click(h, p, PointerButton::Primary);
    click(h, p, PointerButton::Secondary);
}

fn copy_from_page_menu(h: &mut Harness<'static, PdfCraftApp>, x: f32, y: f32) {
    open_page_menu(h, x, y);
    h.get_by_label("Copy text").click();
    h.run_steps(6);
}

fn copy_from_card_menu(h: &mut Harness<'static, PdfCraftApp>, x: f32, y: f32) {
    click(h, at(h, x, y), PointerButton::Primary);
    h.get_by_label("More").click();
    h.run_steps(2);
    h.get_by_label("Copy text").click();
    h.run_steps(6);
}

#[test]
fn copy_text_on_a_highlight_without_a_note_copies_the_marked_text() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[highlight(&[ALPHA], None)]), &clipboard);
    copy_from_page_menu(&mut h, 30.0, 155.0);
    assert_eq!(clipboard.copied().as_deref(), Some("Alpha"), "the neighbouring word is left out");
}

#[test]
fn the_comments_panel_menu_copies_the_marked_text_too() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[highlight(&[ALPHA], None)]), &clipboard);
    copy_from_card_menu(&mut h, 30.0, 155.0);
    assert_eq!(clipboard.copied().as_deref(), Some("Alpha"));
}

#[test]
fn a_mark_over_two_lines_copies_one_line_per_marked_line() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[highlight(&[LINE_1, DELTA], None)]), &clipboard);
    copy_from_page_menu(&mut h, 30.0, 155.0);
    assert_eq!(clipboard.copied().as_deref(), Some("Alpha beta gamma\nDelta"));
}

#[test]
fn a_highlight_with_a_note_still_copies_the_note() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[highlight(&[ALPHA], Some("Check this"))]), &clipboard);
    copy_from_page_menu(&mut h, 30.0, 155.0);
    assert_eq!(clipboard.copied().as_deref(), Some("Check this"));
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[highlight(&[ALPHA], Some("Check this"))]), &clipboard);
    copy_from_card_menu(&mut h, 30.0, 155.0);
    assert_eq!(clipboard.copied().as_deref(), Some("Check this"));
}

/// A mark over no text (a scan, or blank paper) leaves "Copy text" off and the clipboard as it was.
#[test]
fn a_mark_over_no_text_writes_nothing() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[highlight(&[BLANK], None)]), &clipboard);
    assert!(h.state_mut().views[0].select_all());
    assert!(h.execute("edit.copy"));
    h.run_steps(4);
    let before = clipboard.writes().len();
    assert_eq!(clipboard.copied().as_deref(), Some("Alpha beta gamma\nDelta epsilon"));
    open_page_menu(&mut h, 30.0, 50.0);
    let row = h.get_by_label("Copy text");
    assert!(row.accesskit_node().is_disabled(), "nothing to copy, so the row is off");
    row.click();
    h.run_steps(4);
    assert_eq!(clipboard.writes().len(), before, "nothing was written");
    assert_eq!(clipboard.copied().as_deref(), Some("Alpha beta gamma\nDelta epsilon"));
}

/// Why a disabled "Copy text" is off is the row's description, and shows beside it once it is hovered.
fn assert_reason_shown(h: &mut Harness<'static, PdfCraftApp>, reason: &str) {
    let row = h.get_by_label("Copy text");
    assert!(row.accesskit_node().is_disabled(), "the row is off");
    assert_eq!(row.accesskit_node().description().as_deref(), Some(reason), "a screen reader is told why");
    row.hover();
    h.run_steps(30);
    assert!(h.query_by_label(reason).is_some(), "the reason {reason:?} is shown");
}

/// The page menu's row says why when the mark covers only blank glyphs, and nothing is written.
#[test]
fn the_page_menu_says_why_a_blank_mark_cannot_be_copied() {
    let clipboard = RecordingClipboard::default();
    let content = "BT /F1 14 Tf 20 150 Td (Alpha) Tj 0 -24 Td (     ) Tj ET";
    let mut h = harness(page_of(content, &[highlight(&[DELTA], None)]), &clipboard);
    open_page_menu(&mut h, 30.0, 131.0);
    assert_reason_shown(&mut h, "There is no text to copy");
    h.get_by_label("Copy text").click();
    h.run_steps(4);
    assert!(clipboard.writes().is_empty(), "nothing was written");
}

/// The Comments panel's card menu says why too, and its row is off.
#[test]
fn the_card_menu_says_why_a_mark_over_no_text_cannot_be_copied() {
    let clipboard = RecordingClipboard::default();
    let mut h = harness(page(&[highlight(&[BLANK], None)]), &clipboard);
    let p = at(&h, 30.0, 50.0);
    click(&mut h, p, PointerButton::Primary);
    h.get_by_label("More").click();
    h.run_steps(2);
    assert_reason_shown(&mut h, "There is no text to copy");
    assert!(clipboard.writes().is_empty());
}

/// A document that withholds copying keeps its marked text in: a notice, and no write.
#[test]
fn marked_text_follows_the_documents_copying_permission() {
    let clipboard = RecordingClipboard::default();
    let bytes = crate::editing::encrypted(page(&[highlight(&[ALPHA], None)]), pdfcraft_cos::Algorithm::Aes256, "", "owner", -1 ^ 0b1_0000);
    let mut h = harness(bytes, &clipboard);
    copy_from_page_menu(&mut h, 30.0, 155.0);
    assert!(clipboard.writes().is_empty(), "nothing was copied");
    assert_eq!(support::shown_notice(&h).as_deref(), Some("The document's security settings don't allow copying text and images"));
}
